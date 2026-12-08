package handler

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"privasync/server/internal/audit"
	"privasync/server/internal/config"
	"privasync/server/internal/mail"
	"privasync/server/internal/repository"
)

// Sensitive account actions must re-authenticate with the current password:
// missing or wrong -> 401 CURRENT_PASSWORD_WRONG and no side effect, correct
// -> the normal success status.
func TestSensitiveAccountActions_RequireCurrentPassword(t *testing.T) {
	env := newTestEnv(t)
	mailer, err := mail.New(config.SMTPConfig{Enabled: false})
	if err != nil {
		t.Fatalf("mail.New: %v", err)
	}
	h := NewAuthHandler(env.users, audit.NewRepository(env.pool), env.storage, mailer, authCfg(),
		"http://localhost", "PrivaSync").
		WithPasskeys(repository.NewPasskeyRepository(env.pool)).
		WithAppPasswords(repository.NewAppPasswordRepository(env.pool))

	secret := "JBSWY3DPEHPK3PXP"
	cases := []struct {
		name        string
		totpEnabled bool
		call        func(http.ResponseWriter, *http.Request)
		body        string // %s is replaced by the password JSON value
		wantOK      int
	}{
		{"totp setup", false, h.SetupTOTP, `{"current_password":%s}`, http.StatusOK},
		{"totp disable", true, h.DisableTOTP, `{"current_password":%s}`, http.StatusNoContent},
		{"backup codes regenerate", true, h.RegenerateBackupCodes, `{"current_password":%s}`, http.StatusOK},
		{"passkey register begin", false, h.RegisterPasskeyBegin, `{"current_password":%s}`, http.StatusOK},
		{"app password create", false, h.CreateAppPassword, `{"name":"Laptop","current_password":%s}`, http.StatusOK},
		{"email change", false, h.RequestEmailChange, `{"new_email":"reauth_x@t.local","current_password":%s}`, http.StatusAccepted},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			claims := createTestUser(t, env)
			if tc.totpEnabled {
				if err := env.users.UpdateTOTP(context.Background(), claims.UserID, &secret, true); err != nil {
					t.Fatalf("enable totp: %v", err)
				}
			}
			do := func(body string) *httptest.ResponseRecorder {
				w := httptest.NewRecorder()
				tc.call(w, reqWithClaims(http.MethodPost, "/x", strings.NewReader(body), claims))
				return w
			}
			for label, pw := range map[string]string{"empty": `""`, "wrong": `"not-the-password"`} {
				w := do(strings.Replace(tc.body, "%s", pw, 1))
				if w.Code != http.StatusUnauthorized {
					t.Fatalf("%s password: status = %d, want 401; body=%s", label, w.Code, w.Body.String())
				}
				assertCode(t, w, ErrCurrentPasswordWrong)
			}
			// Field absent altogether.
			if w := do(`{"name":"Laptop","new_email":"reauth_x@t.local"}`); w.Code != http.StatusUnauthorized {
				t.Fatalf("missing password: status = %d, want 401", w.Code)
			}

			pw, _ := json.Marshal(testPassword)
			if w := do(strings.Replace(tc.body, "%s", string(pw), 1)); w.Code != tc.wantOK {
				t.Fatalf("correct password: status = %d, want %d; body=%s", w.Code, tc.wantOK, w.Body.String())
			}
		})
	}
}

// TOTP setup must not silently replace the secret of an already-active 2FA.
func TestSetupTOTP_RejectedWhileEnabled(t *testing.T) {
	env := newTestEnv(t)
	h := NewAuthHandler(env.users, audit.NewRepository(env.pool), env.storage, nil, authCfg(), "http://localhost", "PrivaSync")
	claims := createTestUser(t, env)
	secret := "JBSWY3DPEHPK3PXP"
	if err := env.users.UpdateTOTP(context.Background(), claims.UserID, &secret, true); err != nil {
		t.Fatalf("enable totp: %v", err)
	}
	w := httptest.NewRecorder()
	h.SetupTOTP(w, reqWithClaims(http.MethodPost, "/auth/totp/setup", pwReader(), claims))
	if w.Code != http.StatusConflict {
		t.Fatalf("status = %d, want 409; body=%s", w.Code, w.Body.String())
	}
	assertCode(t, w, ErrTotpAlreadyEnabled)
	u, _ := env.users.FindByID(context.Background(), claims.UserID)
	if u.TOTPSecret == nil || *u.TOTPSecret != secret || !u.TOTPEnabled {
		t.Fatalf("totp state changed by rejected setup")
	}
}
