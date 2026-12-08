package handler

import (
	"bytes"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"testing"

	"privasync/server/internal/auth"
)

// registerVirtualPasskey registers va for the user through the real handlers.
func registerVirtualPasskey(t *testing.T, authH *AuthHandler, claims *auth.Claims, va *virtualAuthenticator) {
	t.Helper()
	beginW := httptest.NewRecorder()
	authH.RegisterPasskeyBegin(beginW, reqWithClaims(http.MethodPost, "/api/v1/auth/passkey/register/begin", pwReader(), claims))
	var begun beginPasskeyResponse
	decodeBody(t, beginW, &begun)
	body, _ := json.Marshal(map[string]any{
		"challenge_token": begun.ChallengeToken,
		"credential":      json.RawMessage(va.registrationResponseJSON(t, challengeFromOptions(t, begun.Options), "localhost", "http://localhost")),
	})
	finishW := httptest.NewRecorder()
	authH.RegisterPasskeyFinish(finishW, reqWithClaims(http.MethodPost, "/api/v1/auth/passkey/register/finish", bytes.NewReader(body), claims))
	if finishW.Code != http.StatusCreated {
		t.Fatalf("registration finish status=%d body=%s", finishW.Code, finishW.Body.String())
	}
}

// loginVirtualPasskey runs a discoverable login ceremony and returns the
// finish response (and the begin options, for inspection).
func loginVirtualPasskey(t *testing.T, authH *AuthHandler, claims *auth.Claims, va *virtualAuthenticator) (*httptest.ResponseRecorder, json.RawMessage) {
	t.Helper()
	beginW := httptest.NewRecorder()
	authH.PasskeyLoginBegin(beginW, httptest.NewRequest(http.MethodPost, "/api/v1/auth/passkey/login/begin", nil))
	var begun beginPasskeyResponse
	decodeBody(t, beginW, &begun)
	userHandle, _ := claims.UserID.MarshalBinary()
	body, _ := json.Marshal(map[string]any{
		"challenge_token": begun.ChallengeToken,
		"credential":      json.RawMessage(va.assertionResponseJSON(t, challengeFromOptions(t, begun.Options), "localhost", "http://localhost", userHandle)),
	})
	finishW := httptest.NewRecorder()
	authH.PasskeyLoginFinish(finishW, httptest.NewRequest(http.MethodPost, "/api/v1/auth/passkey/login/finish", bytes.NewReader(body)))
	return finishW, begun.Options
}

// The server demands user verification: the login options say so, and an
// assertion without the UV flag is refused.
func TestPasskeyLoginFinish_RejectsAssertionWithoutUserVerification(t *testing.T) {
	authH, _, env := newPasskeyTestEnv(t)
	claims := createTestUser(t, env)
	va := newVirtualAuthenticator(t)
	registerVirtualPasskey(t, authH, claims, va)

	va.noUV = true
	w, options := loginVirtualPasskey(t, authH, claims, va)
	if w.Code != http.StatusUnauthorized {
		t.Fatalf("status=%d, want 401; body=%s", w.Code, w.Body.String())
	}
	assertCode(t, w, ErrPasskeyVerificationFailed)

	var parsed struct {
		PublicKey struct {
			UserVerification string `json:"userVerification"`
		} `json:"publicKey"`
	}
	if err := json.Unmarshal(options, &parsed); err != nil {
		t.Fatalf("parse options: %v", err)
	}
	if parsed.PublicKey.UserVerification != "required" {
		t.Errorf("userVerification = %q, want required", parsed.PublicKey.UserVerification)
	}
}

// A sign counter that does not advance signals a cloned authenticator; the
// login is refused.
func TestPasskeyLoginFinish_RejectsCloneWarning(t *testing.T) {
	authH, _, env := newPasskeyTestEnv(t)
	claims := createTestUser(t, env)
	va := newVirtualAuthenticator(t)
	registerVirtualPasskey(t, authH, claims, va)

	va.signCount = 10
	if w, _ := loginVirtualPasskey(t, authH, claims, va); w.Code != http.StatusOK {
		t.Fatalf("first login status=%d body=%s", w.Code, w.Body.String())
	}

	va.signCount = 5 // behind the stored counter
	w, _ := loginVirtualPasskey(t, authH, claims, va)
	if w.Code != http.StatusUnauthorized {
		t.Fatalf("cloned login status=%d, want 401; body=%s", w.Code, w.Body.String())
	}
	assertCode(t, w, ErrPasskeyVerificationFailed)
}
