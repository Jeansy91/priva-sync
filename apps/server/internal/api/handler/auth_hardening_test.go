package handler

import (
	"bytes"
	"context"
	"encoding/json"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/google/uuid"

	"privasync/server/internal/api/middleware"
	"privasync/server/internal/auth"
	"privasync/server/internal/config"
	"privasync/server/internal/model"
	"privasync/server/internal/repository"
)

// ─── helpers ─────────────────────────────────────────────────────────────────

// logCapture records slog records; with a disabled Mailer every send leaves a
// debug record carrying recipient and subject, which is what the mail
// assertions below read.
type logCapture struct {
	mu   sync.Mutex
	recs []slog.Record
}

func (c *logCapture) Enabled(context.Context, slog.Level) bool { return true }
func (c *logCapture) Handle(_ context.Context, r slog.Record) error {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.recs = append(c.recs, r)
	return nil
}
func (c *logCapture) WithAttrs([]slog.Attr) slog.Handler { return c }
func (c *logCapture) WithGroup(string) slog.Handler      { return c }

func captureLogs(t *testing.T) *logCapture {
	t.Helper()
	c := &logCapture{}
	prev := slog.Default()
	slog.SetDefault(slog.New(c))
	t.Cleanup(func() { slog.SetDefault(prev) })
	return c
}

// mailsTo returns the subjects of mails the disabled mailer was asked to send
// to the given address.
func (c *logCapture) mailsTo(addr string) []string {
	c.mu.Lock()
	defer c.mu.Unlock()
	var subjects []string
	for _, r := range c.recs {
		if r.Message != "mail: noop send" {
			continue
		}
		var to, subject string
		r.Attrs(func(a slog.Attr) bool {
			switch a.Key {
			case "to":
				to = a.Value.String()
			case "subject":
				subject = a.Value.String()
			}
			return true
		})
		if to == addr {
			subjects = append(subjects, subject)
		}
	}
	return subjects
}

// ─── Fix #6: tokens are tied to the stored account ───────────────────────────

func authenticateOnce(t *testing.T, env *testEnv, tok string, require func(http.Handler) http.Handler) int {
	t.Helper()
	var h http.Handler = http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) { w.WriteHeader(http.StatusOK) })
	if require != nil {
		h = require(h)
	}
	h = middleware.Authenticate("test-secret", env.users)(h)
	r := httptest.NewRequest(http.MethodGet, "/", nil)
	r.Header.Set("Authorization", "Bearer "+tok)
	w := httptest.NewRecorder()
	h.ServeHTTP(w, r)
	return w.Code
}

func TestAuthenticate_DeactivationEndsAccessTokensImmediately(t *testing.T) {
	env := newTestEnv(t)
	u := seedUser(t, env, "tv_"+uniqueSuffix(), "tv_"+uniqueSuffix()+"@t.local")
	tok, err := auth.IssueAccessToken("test-secret", time.Hour, u.ID, u.Role, u.TokenVersion)
	if err != nil {
		t.Fatalf("issue: %v", err)
	}
	if code := authenticateOnce(t, env, tok, nil); code != http.StatusOK {
		t.Fatalf("active account: status = %d, want 200", code)
	}

	if err := env.users.SetActive(t.Context(), u.ID, false); err != nil {
		t.Fatalf("deactivate: %v", err)
	}
	if code := authenticateOnce(t, env, tok, nil); code != http.StatusUnauthorized {
		t.Fatalf("deactivated: status = %d, want 401 (token still inside its 15 minutes)", code)
	}

	// Reactivation must not revive tokens from before the deactivation.
	if err := env.users.SetActive(t.Context(), u.ID, true); err != nil {
		t.Fatalf("reactivate: %v", err)
	}
	if code := authenticateOnce(t, env, tok, nil); code != http.StatusUnauthorized {
		t.Fatalf("reactivated: status = %d, want 401 — old token came back to life", code)
	}
}

func TestAuthenticate_DemotedAdminLosesAdminRoutesAtOnce(t *testing.T) {
	env := newTestEnv(t)
	suffix := uniqueSuffix()
	admin, err := env.users.Create(t.Context(), "adm_"+suffix, "adm_"+suffix+"@t.local", testPasswordHash(), model.RoleAdmin)
	if err != nil {
		t.Fatalf("create admin: %v", err)
	}
	registerUserCleanup(t, env.pool, admin.ID)
	tok, err := auth.IssueAccessToken("test-secret", time.Hour, admin.ID, admin.Role, admin.TokenVersion)
	if err != nil {
		t.Fatalf("issue: %v", err)
	}
	if code := authenticateOnce(t, env, tok, middleware.RequireAdmin); code != http.StatusOK {
		t.Fatalf("admin: status = %d, want 200", code)
	}

	if err := env.users.SetRole(t.Context(), admin.ID, model.RoleUser); err != nil {
		t.Fatalf("demote: %v", err)
	}
	if code := authenticateOnce(t, env, tok, middleware.RequireAdmin); code == http.StatusOK {
		t.Fatalf("demoted admin still reached an admin route with a token that says admin")
	}
}

func TestAuthenticate_PasswordChangeInvalidatesIssuedAccessTokens(t *testing.T) {
	env := newTestEnv(t)
	u := seedUser(t, env, "pwtv_"+uniqueSuffix(), "pwtv_"+uniqueSuffix()+"@t.local")
	tok, _ := auth.IssueAccessToken("test-secret", time.Hour, u.ID, u.Role, u.TokenVersion)
	if code := authenticateOnce(t, env, tok, nil); code != http.StatusOK {
		t.Fatalf("before change: status = %d, want 200", code)
	}
	if err := env.users.UpdatePassword(t.Context(), u.ID, testPasswordHash()); err != nil {
		t.Fatalf("update password: %v", err)
	}
	if code := authenticateOnce(t, env, tok, nil); code != http.StatusUnauthorized {
		t.Fatalf("after password change: status = %d, want 401", code)
	}
}

func TestVerify2FA_DeactivatedAccountIsRejected(t *testing.T) {
	h, cfg, u := newTOTPUser(t)
	if err := h.users.(*repository.UserRepository).SetActive(t.Context(), u.ID, false); err != nil {
		t.Fatalf("deactivate: %v", err)
	}
	w := verify2FA(t, h, cfg, u, "totp_code", currentTOTP(t, u))
	if w.Code != http.StatusForbidden {
		t.Fatalf("status = %d, want 403 — a deactivated account finished the 2FA login; body=%s", w.Code, w.Body.String())
	}
	assertCode(t, w, ErrAccountDisabled)
}

// ─── Fix #9: length limits ───────────────────────────────────────────────────

func TestLogin_RejectsOversizedCredentialsBeforeAnyWork(t *testing.T) {
	h, env := newSessionEnv(t)
	long := strings.Repeat("a", maxLoginUsernameLen+1)

	w := postJSON(h.Login, "/auth/login", `{"username":"`+long+`","password":"x"}`)
	if w.Code != http.StatusBadRequest {
		t.Fatalf("long username: status = %d, want 400; body=%s", w.Code, w.Body.String())
	}
	w = postJSON(h.Login, "/auth/login", `{"username":"someone","password":"`+strings.Repeat("p", maxPasswordLen+1)+`"}`)
	if w.Code != http.StatusBadRequest {
		t.Fatalf("long password: status = %d, want 400; body=%s", w.Code, w.Body.String())
	}

	var n int
	if err := env.pool.QueryRow(t.Context(),
		`SELECT count(*) FROM login_attempts WHERE username = $1 OR username = 'someone'`, long).Scan(&n); err != nil {
		t.Fatalf("count: %v", err)
	}
	if n != 0 {
		t.Errorf("oversized credentials left %d login_attempts rows", n)
	}
}

func TestChangePassword_RejectsOverlongNewPassword(t *testing.T) {
	h, env := newAuthTestEnv(t)
	claims := createTestUser(t, env)
	body := `{"current_password":"` + testPassword + `","new_password":"` + strings.Repeat("n", maxPasswordLen+1) + `"}`
	w := httptest.NewRecorder()
	h.ChangePassword(w, reqWithClaims(http.MethodPut, "/auth/password", bytes.NewBufferString(body), claims))
	if w.Code != http.StatusBadRequest {
		t.Fatalf("status = %d, want 400; body=%s", w.Code, w.Body.String())
	}
	assertCode(t, w, ErrPasswordTooLong)
}

// ─── Fix #10: second-factor brake ────────────────────────────────────────────

func twoFASessionToken(t *testing.T, cfg config.AuthConfig, u *model.User) string {
	t.Helper()
	tok, err := auth.Issue2FASessionToken(cfg.JWTSecret, cfg.TwoFASessionTTL, u.ID)
	if err != nil {
		t.Fatalf("Issue2FASessionToken: %v", err)
	}
	return tok
}

func verify2FAWith(h *AuthHandler, token, field, code string) *httptest.ResponseRecorder {
	body := bytes.NewBufferString(`{"session_token":"` + token + `","` + field + `":"` + code + `"}`)
	w := httptest.NewRecorder()
	h.Verify2FA(w, httptest.NewRequest(http.MethodPost, "/auth/2fa", body))
	return w
}

// Five misses burn the 2FA session token, and the user is then locked out of
// the second factor for the window even with a brand-new session token.
func TestVerify2FA_FailureBudgetRetiresSessionAndLocksUser(t *testing.T) {
	h, cfg, u := newTOTPUser(t)
	// The shared login counter must not be what stops us here.
	h.cfg.MaxLoginAttempts = 1000
	session := twoFASessionToken(t, cfg, u)

	for i := 0; i < 5; i++ {
		if w := verify2FAWith(h, session, "totp_code", "000000"); w.Code != http.StatusUnauthorized {
			t.Fatalf("miss %d: status = %d, want 401; body=%s", i+1, w.Code, w.Body.String())
		}
	}

	// Same session, correct code: the token is dead.
	w := verify2FAWith(h, session, "totp_code", currentTOTP(t, u))
	if w.Code != http.StatusUnauthorized {
		t.Fatalf("retired session: status = %d, want 401; body=%s", w.Code, w.Body.String())
	}
	assertCode(t, w, ErrInvalidSessionToken)

	// Fresh session (the attacker re-enters the password): still locked.
	w = verify2FAWith(h, twoFASessionToken(t, cfg, u), "totp_code", currentTOTP(t, u))
	if w.Code != http.StatusTooManyRequests {
		t.Fatalf("new session during lockout: status = %d, want 429; body=%s", w.Code, w.Body.String())
	}
}

func TestVerify2FA_BudgetEndsWithItsWindow(t *testing.T) {
	h, cfg, u := newTOTPUser(t)
	h.cfg.MaxLoginAttempts = 1000
	for i := 0; i < 5; i++ {
		verify2FAWith(h, twoFASessionToken(t, cfg, u), "totp_code", "000000")
	}
	if w := verify2FAWith(h, twoFASessionToken(t, cfg, u), "totp_code", currentTOTP(t, u)); w.Code != http.StatusTooManyRequests {
		t.Fatalf("locked: status = %d, want 429", w.Code)
	}

	pool := getTestPool(t)
	if _, err := pool.Exec(t.Context(),
		`UPDATE second_factor_failures SET created_at = NOW() - INTERVAL '1 hour' WHERE user_id = $1`, u.ID); err != nil {
		t.Fatalf("age failures: %v", err)
	}
	if w := verify2FAWith(h, twoFASessionToken(t, cfg, u), "totp_code", currentTOTP(t, u)); w.Code != http.StatusOK {
		t.Fatalf("after the window: status = %d, want 200; body=%s", w.Code, w.Body.String())
	}
}

func TestVerify2FA_BackupCodeMissesUseTheSameBudget(t *testing.T) {
	h, cfg, u := newTOTPUser(t)
	h.cfg.MaxLoginAttempts = 1000
	for i := 0; i < 5; i++ {
		if w := verify2FAWith(h, twoFASessionToken(t, cfg, u), "backup_code", "dead-beef-dead-beef"); w.Code != http.StatusUnauthorized {
			t.Fatalf("miss %d: status = %d, want 401", i+1, w.Code)
		}
	}
	if w := verify2FAWith(h, twoFASessionToken(t, cfg, u), "backup_code", "dead-beef-dead-beef"); w.Code != http.StatusTooManyRequests {
		t.Fatalf("status = %d, want 429 once the budget is spent", w.Code)
	}
}

func TestVerify2FA_SuccessClearsTheFailureCount(t *testing.T) {
	h, cfg, u := newTOTPUser(t)
	h.cfg.MaxLoginAttempts = 1000
	for i := 0; i < 4; i++ {
		verify2FAWith(h, twoFASessionToken(t, cfg, u), "totp_code", "000000")
	}
	if w := verify2FAWith(h, twoFASessionToken(t, cfg, u), "totp_code", currentTOTP(t, u)); w.Code != http.StatusOK {
		t.Fatalf("status = %d, want 200; body=%s", w.Code, w.Body.String())
	}
	perUser, _, err := h.users.CountSecondFactorFailures(t.Context(), u.ID, "", time.Hour)
	if err != nil {
		t.Fatalf("count: %v", err)
	}
	if perUser != 0 {
		t.Errorf("failures after success = %d, want 0", perUser)
	}
}

func TestVerify2FA_WarnsTheOwnerByMailWhenTheBudgetIsSpent(t *testing.T) {
	h, cfg, u := newTOTPUser(t)
	h.cfg.MaxLoginAttempts = 1000
	h.mailer = disabledMailer(t)
	logs := captureLogs(t)

	for i := 0; i < 4; i++ {
		verify2FAWith(h, twoFASessionToken(t, cfg, u), "totp_code", "000000")
	}
	if got := logs.mailsTo(u.Email); len(got) != 0 {
		t.Fatalf("warning mail sent after 4 misses: %v", got)
	}
	verify2FAWith(h, twoFASessionToken(t, cfg, u), "totp_code", "000000")
	got := logs.mailsTo(u.Email)
	if len(got) != 1 || !strings.Contains(got[0], "2FA") {
		t.Fatalf("mails after the 5th miss = %v, want exactly one 2FA warning", got)
	}
	// Further (locked) attempts must not mail again.
	verify2FAWith(h, twoFASessionToken(t, cfg, u), "totp_code", "000000")
	if got := logs.mailsTo(u.Email); len(got) != 1 {
		t.Fatalf("mails after a locked attempt = %v, want still one", got)
	}
}

// ─── Fix #21: passkeys and the reset link ────────────────────────────────────

func seedPasskey(t *testing.T, passkeys *repository.PasskeyRepository, userID uuid.UUID) {
	t.Helper()
	if _, err := passkeys.Create(t.Context(), userID, []byte(uuid.NewString()), []byte(`{}`), "k"); err != nil {
		t.Fatalf("create passkey: %v", err)
	}
}

func TestConfirmPasswordReset_RemovesPasskeysButChangePasswordKeepsThem(t *testing.T) {
	authH, passkeys, env := newPasskeyTestEnv(t)
	u := seedUser(t, env, "pk_"+uniqueSuffix(), "pk_"+uniqueSuffix()+"@t.local")
	seedPasskey(t, passkeys, u.ID)

	// Knowing the old password and changing it: passkeys stay.
	claims := &auth.Claims{UserID: u.ID, Role: u.Role, TokenType: auth.TokenTypeAccess}
	body := `{"current_password":"` + testPassword + `","new_password":"another-long-password-1"}`
	w := httptest.NewRecorder()
	authH.ChangePassword(w, reqWithClaims(http.MethodPut, "/auth/password", bytes.NewBufferString(body), claims))
	if w.Code != http.StatusOK {
		t.Fatalf("change: status = %d; body=%s", w.Code, w.Body.String())
	}
	rows, err := passkeys.ListByUser(t.Context(), u.ID)
	if err != nil || len(rows) != 1 {
		t.Fatalf("passkeys after a normal password change = %d (err %v), want 1", len(rows), err)
	}

	// Recovering through the mailed link: passkeys go.
	token := "reset-" + uniqueSuffix()
	if err := env.users.CreatePasswordResetToken(t.Context(), u.ID, token, time.Now().Add(time.Hour)); err != nil {
		t.Fatalf("create reset token: %v", err)
	}
	w = postJSON(authH.ConfirmPasswordReset, "/auth/password/reset-confirm",
		`{"token":"`+token+`","new_password":"a-brand-new-password-2"}`)
	if w.Code != http.StatusNoContent {
		t.Fatalf("reset: status = %d; body=%s", w.Code, w.Body.String())
	}
	rows, err = passkeys.ListByUser(t.Context(), u.ID)
	if err != nil {
		t.Fatalf("list: %v", err)
	}
	if len(rows) != 0 {
		t.Fatalf("passkeys after a mailed-link reset = %d, want 0", len(rows))
	}
}

// A password change ends every other session but keeps the caller's own: the
// response carries a fresh access token that passes the authenticator under
// the bumped token_version, plus a new refresh cookie; the old refresh token
// of another session is gone.
func TestChangePassword_KeepsTheCallersOwnSession(t *testing.T) {
	h, env := newAuthTestEnv(t)
	h.cfg = authCfg()
	u := seedUser(t, env, "own_"+uniqueSuffix(), "own_"+uniqueSuffix()+"@t.local")
	other := "refresh-" + uniqueSuffix()
	if err := env.users.CreateRefreshToken(t.Context(), u.ID, other, time.Now().Add(time.Hour)); err != nil {
		t.Fatalf("create refresh: %v", err)
	}
	oldTok, _ := auth.IssueAccessToken(h.cfg.JWTSecret, time.Hour, u.ID, u.Role, u.TokenVersion)

	claims := &auth.Claims{UserID: u.ID, Role: u.Role, TokenType: auth.TokenTypeAccess}
	body := `{"current_password":"` + testPassword + `","new_password":"another-long-password-1"}`
	w := httptest.NewRecorder()
	h.ChangePassword(w, reqWithClaims(http.MethodPut, "/auth/password", bytes.NewBufferString(body), claims))
	if w.Code != http.StatusOK {
		t.Fatalf("status = %d; body=%s", w.Code, w.Body.String())
	}
	var resp struct {
		AccessToken string `json:"access_token"`
	}
	decodeBody(t, w, &resp)
	if resp.AccessToken == "" || !hasCookie(w, "refresh_token") || !hasCookie(w, middleware.SSECookieName) {
		t.Fatalf("response lacks a fresh session: token=%q cookies=%v", resp.AccessToken, w.Result().Cookies())
	}
	// Authenticate with the new token; the pre-change one is dead.
	h.cfg.JWTSecret = authCfg().JWTSecret
	check := func(tok string) int {
		next := http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {})
		rr := httptest.NewRecorder()
		req := httptest.NewRequest(http.MethodGet, "/", nil)
		req.Header.Set("Authorization", "Bearer "+tok)
		middleware.Authenticate(h.cfg.JWTSecret, env.users)(next).ServeHTTP(rr, req)
		return rr.Code
	}
	if code := check(resp.AccessToken); code != http.StatusOK {
		t.Errorf("new access token: status = %d, want 200", code)
	}
	if code := check(oldTok); code != http.StatusUnauthorized {
		t.Errorf("old access token: status = %d, want 401", code)
	}
	if _, err := env.users.FindRefreshToken(t.Context(), other); err == nil {
		t.Error("another session's refresh token survived the password change")
	}
}

func TestRegisterPasskeyFinish_NotifiesTheOwnerByMail(t *testing.T) {
	authH, _, env := newPasskeyTestEnv(t)
	authH.mailer = disabledMailer(t)
	claims := createTestUser(t, env)
	owner, err := env.users.FindByID(t.Context(), claims.UserID)
	if err != nil {
		t.Fatalf("find: %v", err)
	}
	logs := captureLogs(t)
	va := newVirtualAuthenticator(t)

	beginW := httptest.NewRecorder()
	authH.RegisterPasskeyBegin(beginW, reqWithClaims(http.MethodPost, "/begin", pwReader(), claims))
	var begun beginPasskeyResponse
	decodeBody(t, beginW, &begun)
	credentialJSON := va.registrationResponseJSON(t, challengeFromOptions(t, begun.Options), "localhost", "http://localhost")
	finishBody, _ := json.Marshal(map[string]any{
		"challenge_token": begun.ChallengeToken,
		"credential":      json.RawMessage(credentialJSON),
		"name":            "Work laptop",
	})
	w := httptest.NewRecorder()
	authH.RegisterPasskeyFinish(w, reqWithClaims(http.MethodPost, "/finish", bytes.NewReader(finishBody), claims))
	if w.Code != http.StatusCreated {
		t.Fatalf("finish: status = %d; body=%s", w.Code, w.Body.String())
	}

	got := logs.mailsTo(owner.Email)
	if len(got) != 1 || !strings.Contains(strings.ToLower(got[0]), "passkey") {
		t.Fatalf("mails to the owner = %v, want one passkey notification", got)
	}
}

// ─── Fix #22: per-account reset-mail budget ──────────────────────────────────

func TestRequestPasswordReset_PerAccountMailBudget(t *testing.T) {
	h, env := newPasswordResetEnv(t)
	u := seedUser(t, env, "rl_"+uniqueSuffix(), "rl_"+uniqueSuffix()+"@t.local")
	logs := captureLogs(t)

	for i := 0; i < 6; i++ {
		w := postJSON(h.RequestPasswordReset, "/auth/password/reset-request", `{"email":"`+u.Email+`"}`)
		if w.Code != http.StatusOK || w.Body.Len() != 0 {
			t.Fatalf("request %d: status = %d body=%q — every answer must look the same", i+1, w.Code, w.Body.String())
		}
	}
	var tokens int
	if err := env.pool.QueryRow(t.Context(),
		`SELECT count(*) FROM password_reset_tokens WHERE user_id = $1`, u.ID).Scan(&tokens); err != nil {
		t.Fatalf("count tokens: %v", err)
	}
	if tokens != passwordResetMailsPerWindow {
		t.Errorf("reset tokens = %d, want %d", tokens, passwordResetMailsPerWindow)
	}
	if n := len(logs.mailsTo(u.Email)); n != passwordResetMailsPerWindow {
		t.Errorf("reset mails = %d, want %d", n, passwordResetMailsPerWindow)
	}
}

// ─── Fix #34: username change ────────────────────────────────────────────────

func putUsername(h *AuthHandler, claims *auth.Claims, username, password string) *httptest.ResponseRecorder {
	b, _ := json.Marshal(map[string]string{"username": username, "current_password": password})
	w := httptest.NewRecorder()
	h.SetUsername(w, reqWithClaims(http.MethodPut, "/auth/profile/username", bytes.NewReader(b), claims))
	return w
}

func TestSetUsername_RequiresCurrentPassword(t *testing.T) {
	h, env := newAuthTestEnv(t)
	claims := createTestUser(t, env)
	name := "pwcheck_" + uniqueSuffix()

	for _, pw := range []string{"", "not-the-password"} {
		w := putUsername(h, claims, name, pw)
		if w.Code != http.StatusUnauthorized {
			t.Fatalf("password %q: status = %d, want 401; body=%s", pw, w.Code, w.Body.String())
		}
		assertCode(t, w, ErrCurrentPasswordWrong)
	}
	u, _ := env.users.FindByID(t.Context(), claims.UserID)
	if u.Username == name {
		t.Fatal("username changed without a valid password")
	}
	if w := putUsername(h, claims, name, testPassword); w.Code != http.StatusNoContent {
		t.Fatalf("correct password: status = %d; body=%s", w.Code, w.Body.String())
	}
}

func TestSetUsername_RejectsInvalidNames(t *testing.T) {
	h, env := newAuthTestEnv(t)
	claims := createTestUser(t, env)
	for _, bad := range []string{
		"ab",                                  // too short
		strings.Repeat("a", maxUsernameLen+1), // too long
		"has space",
		"semi;colon",
		"slash/name",
		"<script>",
		"-leading-dash",
		"tab\tname",
		"new\nline",
		"‮evil", // right-to-left override
	} {
		w := putUsername(h, claims, bad, testPassword)
		if w.Code != http.StatusBadRequest {
			t.Errorf("username %q: status = %d, want 400", bad, w.Code)
			continue
		}
		assertCode(t, w, ErrUsernameInvalid)
	}
}

// Decomposed and precomposed spellings are one name: it is stored NFC.
func TestSetUsername_StoresNFCAndAllowsUnicodeLetters(t *testing.T) {
	h, env := newAuthTestEnv(t)
	claims := createTestUser(t, env)
	suffix := uniqueSuffix()
	decomposed := "José_" + suffix // e + combining acute
	if w := putUsername(h, claims, decomposed, testPassword); w.Code != http.StatusNoContent {
		t.Fatalf("status = %d; body=%s", w.Code, w.Body.String())
	}
	u, _ := env.users.FindByID(t.Context(), claims.UserID)
	if want := "José_" + suffix; u.Username != want {
		t.Fatalf("stored username = %+q, want NFC %+q", u.Username, want)
	}
}

func TestSetUsername_UniquenessIgnoresLetterCase(t *testing.T) {
	h, env := newAuthTestEnv(t)
	c1 := createTestUser(t, env)
	c2 := createTestUser(t, env)
	other, _ := env.users.FindByID(t.Context(), c2.UserID)

	w := putUsername(h, c1, strings.ToUpper(other.Username), testPassword)
	if w.Code != http.StatusConflict {
		t.Fatalf("status = %d, want 409 for a case variant of an existing name; body=%s", w.Code, w.Body.String())
	}

	// The same holds when an account is created directly.
	_, err := env.users.Create(t.Context(), strings.ToUpper(other.Username), "dup_"+uniqueSuffix()+"@t.local", "x", model.RoleUser)
	if err != repository.ErrConflict {
		t.Fatalf("Create with a case variant: err = %v, want ErrConflict", err)
	}
}

func TestNormalizeUsername(t *testing.T) {
	ok := map[string]string{
		"alice":     "alice",
		"  alice  ": "alice",
		"a.b_c-d":   "a.b_c-d",
		"Zoë":       "Zoë",
		"田中太郎":      "田中太郎",
		"user123":   "user123",
		"e\u0301e\u0301e": "\u00e9\u00e9e",
	}
	for in, want := range ok {
		got, msg := normalizeUsername(in)
		if msg != "" || got != want {
			t.Errorf("normalizeUsername(%q) = %q, %q; want %q", in, got, msg, want)
		}
	}
	for _, in := range []string{"", "  ", "ab", ".dot", "_under", "a b", "a@b", "a\x00b", "\xff\xfe\xfd"} {
		if got, msg := normalizeUsername(in); msg == "" {
			t.Errorf("normalizeUsername(%q) = %q accepted, want rejection", in, got)
		}
	}
}

// ─── Fix #35: one password policy ────────────────────────────────────────────

func TestPasswordPolicy_SetupChangeAndResetShareOneRule(t *testing.T) {
	for _, tc := range []struct {
		pw       string
		wantCode string
	}{
		{"short", ErrPasswordTooShort},
		{"elevenchars", ErrPasswordTooShort}, // 11 bytes
		{"twelve-chars", ""},
		{strings.Repeat("x", maxPasswordLen), ""},
		{strings.Repeat("x", maxPasswordLen+1), ErrPasswordTooLong},
	} {
		code, _ := passwordPolicyViolation(tc.pw, ErrPasswordTooShort)
		if code != tc.wantCode {
			t.Errorf("passwordPolicyViolation(len %d) = %q, want %q", len(tc.pw), code, tc.wantCode)
		}
	}
}

func TestSetupHandler_Complete_RejectsElevenCharacterPassword(t *testing.T) {
	h, _ := setupHandlerNeedingSetup(t)
	w := postJSON(h.Complete, "/setup", `{"token":"x","username":"admin_ok","email":"a@t.local","password":"elevenchars"}`)
	if w.Code != http.StatusBadRequest {
		t.Fatalf("status = %d, want 400; body=%s", w.Code, w.Body.String())
	}
	assertCode(t, w, ErrPasswordTooShort)
}

func TestSetupHandler_Complete_RejectsInvalidUsername(t *testing.T) {
	h, _ := setupHandlerNeedingSetup(t)
	w := postJSON(h.Complete, "/setup", `{"token":"x","username":"bad name!","email":"a@t.local","password":"long-enough-password"}`)
	if w.Code != http.StatusBadRequest {
		t.Fatalf("status = %d, want 400; body=%s", w.Code, w.Body.String())
	}
	assertCode(t, w, ErrUsernameInvalid)
}

// ─── Fix #36: e-mail change ──────────────────────────────────────────────────

// The confirm step resolves the clash, including a case variant the UNIQUE
// constraint on users.email would not catch.
func TestConfirmEmailChange_ClashIsResolvedAtConfirm(t *testing.T) {
	h, env := newPasswordResetEnv(t)
	claims := createTestUser(t, env)
	suffix := uniqueSuffix()
	contested := "Contested_" + suffix + "@t.local"

	// Free when requested ...
	w := postEmail(h.RequestEmailChange, claims, `{"new_email":"`+contested+`","current_password":"`+testPassword+`"}`)
	if w.Code != http.StatusAccepted {
		t.Fatalf("request: status = %d, want 202", w.Code)
	}
	// ... but taken, in another spelling, before the link is used.
	seedUser(t, env, "taker_"+suffix, strings.ToLower(contested))

	rawToken := "confirm-" + suffix
	if err := env.users.CreateEmailChangeToken(t.Context(), claims.UserID, contested, rawToken, time.Now().Add(time.Hour)); err != nil {
		t.Fatalf("create token: %v", err)
	}
	r := reqWithClaims(http.MethodPost, "/auth/profile/email-change/confirm",
		bytes.NewBufferString(`{"token":"`+rawToken+`"}`), claims)
	cw := httptest.NewRecorder()
	h.ConfirmEmailChange(cw, r)
	if cw.Code != http.StatusConflict {
		t.Fatalf("confirm: status = %d, want 409; body=%s", cw.Code, cw.Body.String())
	}
	u, _ := env.users.FindByID(t.Context(), claims.UserID)
	if strings.EqualFold(u.Email, contested) {
		t.Fatal("e-mail was changed to an address another account owns")
	}
}

// ─── Fix #37: passkey challenges are single-use ──────────────────────────────

func TestPasskeyChallenge_IsSingleUse(t *testing.T) {
	authH, _, _ := newPasskeyTestEnv(t)
	tok, err := auth.IssuePasskeyChallengeToken(authH.cfg.JWTSecret, time.Minute, uuid.New(), `{"challenge":"c"}`)
	if err != nil {
		t.Fatalf("issue: %v", err)
	}
	if _, _, err := authH.parsePasskeyChallenge(tok); err != nil {
		t.Fatalf("first use: %v", err)
	}
	if _, _, err := authH.parsePasskeyChallenge(tok); err == nil {
		t.Fatal("the same challenge token was accepted twice")
	}
}

func TestRegisterPasskeyFinish_ReplayOfTheSameCeremonyIsRefused(t *testing.T) {
	authH, passkeys, env := newPasskeyTestEnv(t)
	claims := createTestUser(t, env)
	va := newVirtualAuthenticator(t)

	beginW := httptest.NewRecorder()
	authH.RegisterPasskeyBegin(beginW, reqWithClaims(http.MethodPost, "/begin", pwReader(), claims))
	var begun beginPasskeyResponse
	decodeBody(t, beginW, &begun)
	credentialJSON := va.registrationResponseJSON(t, challengeFromOptions(t, begun.Options), "localhost", "http://localhost")
	finishBody, _ := json.Marshal(map[string]any{
		"challenge_token": begun.ChallengeToken,
		"credential":      json.RawMessage(credentialJSON),
		"name":            "k",
	})
	finish := func() *httptest.ResponseRecorder {
		w := httptest.NewRecorder()
		authH.RegisterPasskeyFinish(w, reqWithClaims(http.MethodPost, "/finish", bytes.NewReader(finishBody), claims))
		return w
	}
	if w := finish(); w.Code != http.StatusCreated {
		t.Fatalf("first finish: status = %d; body=%s", w.Code, w.Body.String())
	}
	w := finish()
	if w.Code != http.StatusUnauthorized {
		t.Fatalf("replayed finish: status = %d, want 401; body=%s", w.Code, w.Body.String())
	}
	assertCode(t, w, ErrPasskeyChallengeInvalid)
	rows, _ := passkeys.ListByUser(t.Context(), claims.UserID)
	if len(rows) != 1 {
		t.Fatalf("passkeys = %d, want 1", len(rows))
	}
}

func TestUsedChallenges_ExpiredEntriesAreForgotten(t *testing.T) {
	var u usedChallenges
	if !u.consume("a", time.Now().Add(-time.Hour)) {
		t.Fatal("first consume refused")
	}
	if u.consume("a", time.Now().Add(time.Hour)) {
		t.Fatal("second consume of the same id accepted")
	}
	u.lastSweep = time.Time{}
	if !u.consume("b", time.Now().Add(time.Hour)) {
		t.Fatal("unrelated id refused")
	}
	if _, kept := u.seen["a"]; kept {
		t.Error("expired entry survived the sweep")
	}
	if u.consume("", time.Now().Add(time.Hour)) {
		t.Error("empty id accepted")
	}
}
