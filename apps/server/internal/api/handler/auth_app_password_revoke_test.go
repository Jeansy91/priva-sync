package handler

import (
	"errors"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"privasync/server/internal/audit"
	"privasync/server/internal/repository"
)

// A password reset or change must revoke every app password, so a credential
// minted before the event cannot outlive it.
func TestPasswordResetAndChange_RevokeAppPasswords(t *testing.T) {
	env := newTestEnv(t)
	apRepo := repository.NewAppPasswordRepository(env.pool)
	h := NewAuthHandler(env.users, audit.NewRepository(env.pool), env.storage, nil, authCfg(),
		"http://localhost", "PrivaSync").WithAppPasswords(apRepo)

	t.Run("reset", func(t *testing.T) {
		u := seedUser(t, env, "apr_"+uniqueSuffix(), "apr_"+uniqueSuffix()+"@t.local")
		_, secret, err := apRepo.Create(t.Context(), u.ID, "Laptop")
		if err != nil {
			t.Fatalf("create app password: %v", err)
		}
		token := "reset-token-" + uniqueSuffix()
		if err := env.users.CreatePasswordResetToken(t.Context(), u.ID, token, time.Now().Add(time.Hour)); err != nil {
			t.Fatalf("create token: %v", err)
		}
		w := postJSON(h.ConfirmPasswordReset, "/auth/password/reset-confirm",
			`{"token":"`+token+`","new_password":"brand-new-secret-1"}`)
		if w.Code != http.StatusNoContent {
			t.Fatalf("status = %d, want 204; body=%s", w.Code, w.Body.String())
		}
		if _, err := apRepo.FindBySecret(t.Context(), secret); !errors.Is(err, repository.ErrNotFound) {
			t.Fatalf("app password still valid after reset: err=%v", err)
		}
	})

	t.Run("change", func(t *testing.T) {
		claims := createTestUser(t, env)
		_, secret, err := apRepo.Create(t.Context(), claims.UserID, "Laptop")
		if err != nil {
			t.Fatalf("create app password: %v", err)
		}
		w := httptest.NewRecorder()
		h.ChangePassword(w, reqWithClaims(http.MethodPut, "/auth/password", strings.NewReader(
			`{"current_password":"`+testPassword+`","new_password":"brand-new-secret-1"}`), claims))
		if w.Code != http.StatusNoContent {
			t.Fatalf("status = %d, want 204; body=%s", w.Code, w.Body.String())
		}
		if _, err := apRepo.FindBySecret(t.Context(), secret); !errors.Is(err, repository.ErrNotFound) {
			t.Fatalf("app password still valid after change: err=%v", err)
		}
	})
}
