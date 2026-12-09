package middleware

import (
	"context"
	"errors"
	"net/http"
	"net/http/httptest"
	"testing"
	"time"

	"github.com/google/uuid"

	"privasync/server/internal/auth"
	"privasync/server/internal/model"
	"privasync/server/internal/repository"
)

const testSecret = "test-jwt-secret"

// fakeSessions is a SessionStore with a fixed answer for every user.
type fakeSessions struct {
	state model.UserSession
	err   error
	calls int
}

func (f *fakeSessions) SessionState(context.Context, uuid.UUID) (model.UserSession, error) {
	f.calls++
	return f.state, f.err
}

// anyone is an active account with the given stored role and token_version 0.
func anyone(role model.Role) *fakeSessions {
	return &fakeSessions{state: model.UserSession{IsActive: true, Role: role}}
}

func okHandler() http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.WriteHeader(http.StatusOK)
	})
}

func TestAuthenticate_ValidTokenPassesClaims(t *testing.T) {
	userID := uuid.New()
	tok, err := auth.IssueAccessToken(testSecret, time.Hour, userID, model.RoleAdmin, 0)
	if err != nil {
		t.Fatalf("IssueAccessToken: %v", err)
	}

	var gotClaims *auth.Claims
	next := http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		gotClaims = ClaimsFromContext(r.Context())
		w.WriteHeader(http.StatusOK)
	})

	req := httptest.NewRequest(http.MethodGet, "/", nil)
	req.Header.Set("Authorization", "Bearer "+tok)
	rec := httptest.NewRecorder()

	Authenticate(testSecret, anyone(model.RoleAdmin))(next).ServeHTTP(rec, req)

	if rec.Code != http.StatusOK {
		t.Fatalf("status = %d, want 200", rec.Code)
	}
	if gotClaims == nil || gotClaims.UserID != userID {
		t.Fatalf("claims not propagated correctly: %+v", gotClaims)
	}
}

func TestAuthenticate_MissingTokenRejected(t *testing.T) {
	req := httptest.NewRequest(http.MethodGet, "/", nil)
	rec := httptest.NewRecorder()

	Authenticate(testSecret, anyone(model.RoleUser))(okHandler()).ServeHTTP(rec, req)

	if rec.Code != http.StatusUnauthorized {
		t.Fatalf("status = %d, want 401", rec.Code)
	}
}

func TestAuthenticate_InvalidTokenRejected(t *testing.T) {
	req := httptest.NewRequest(http.MethodGet, "/", nil)
	req.Header.Set("Authorization", "Bearer garbage")
	rec := httptest.NewRecorder()

	Authenticate(testSecret, anyone(model.RoleUser))(okHandler()).ServeHTTP(rec, req)

	if rec.Code != http.StatusUnauthorized {
		t.Fatalf("status = %d, want 401", rec.Code)
	}
}

func TestAuthenticate_WrongTokenTypeRejected(t *testing.T) {
	// A 2FA-session token must not be accepted as a regular access token --
	// otherwise a half-authenticated client could skip the second factor.
	tok, err := auth.Issue2FASessionToken(testSecret, time.Hour, uuid.New())
	if err != nil {
		t.Fatalf("Issue2FASessionToken: %v", err)
	}
	req := httptest.NewRequest(http.MethodGet, "/", nil)
	req.Header.Set("Authorization", "Bearer "+tok)
	rec := httptest.NewRecorder()

	Authenticate(testSecret, anyone(model.RoleUser))(okHandler()).ServeHTTP(rec, req)

	if rec.Code != http.StatusUnauthorized {
		t.Fatalf("status = %d, want 401", rec.Code)
	}
}

// A credential in the query string ends up in the request log, the browser
// history and any Referer sent onwards. The SSE stream now authenticates via
// the sse_token cookie instead, so nothing needs this path.
func TestAuthenticate_QueryParamRejected(t *testing.T) {
	tok, err := auth.IssueAccessToken(testSecret, time.Hour, uuid.New(), model.RoleUser, 0)
	if err != nil {
		t.Fatalf("IssueAccessToken: %v", err)
	}
	req := httptest.NewRequest(http.MethodGet, "/sse?token="+tok, nil)
	rec := httptest.NewRecorder()

	Authenticate(testSecret, anyone(model.RoleUser))(okHandler()).ServeHTTP(rec, req)

	if rec.Code != http.StatusUnauthorized {
		t.Fatalf("status = %d, want 401 — access token accepted from the URL", rec.Code)
	}
}

// AuthenticateSSE serves two callers: the desktop client, which sends a normal
// Bearer header, and the browser's EventSource, which cannot set headers at
// all and therefore relies on the cookie.
func TestAuthenticateSSE(t *testing.T) {
	userID := uuid.New()
	accessToken, err := auth.IssueAccessToken(testSecret, time.Hour, userID, model.RoleUser, 0)
	if err != nil {
		t.Fatalf("IssueAccessToken: %v", err)
	}
	sseToken, err := auth.IssueSSEToken(testSecret, time.Hour, userID, model.RoleUser, 0)
	if err != nil {
		t.Fatalf("IssueSSEToken: %v", err)
	}
	twoFAToken, err := auth.Issue2FASessionToken(testSecret, time.Hour, userID)
	if err != nil {
		t.Fatalf("Issue2FASessionToken: %v", err)
	}

	tests := []struct {
		name   string
		bearer string
		cookie string
		query  string
		want   int
	}{
		{name: "bearer access token from the desktop client", bearer: accessToken, want: http.StatusOK},
		{name: "sse cookie from the browser", cookie: sseToken, want: http.StatusOK},
		{name: "no credential at all", want: http.StatusUnauthorized},
		{name: "query parameter is not a credential", query: accessToken, want: http.StatusUnauthorized},
		{name: "sse token is not accepted as a bearer", bearer: sseToken, want: http.StatusUnauthorized},
		{name: "access token is not accepted as the cookie", cookie: accessToken, want: http.StatusUnauthorized},
		{name: "2fa session token is not accepted", cookie: twoFAToken, want: http.StatusUnauthorized},
		{name: "garbage cookie", cookie: "garbage", want: http.StatusUnauthorized},
	}

	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			url := "/api/v1/events"
			if tt.query != "" {
				url += "?token=" + tt.query
			}
			req := httptest.NewRequest(http.MethodGet, url, nil)
			if tt.bearer != "" {
				req.Header.Set("Authorization", "Bearer "+tt.bearer)
			}
			if tt.cookie != "" {
				req.AddCookie(&http.Cookie{Name: SSECookieName, Value: tt.cookie})
			}

			var gotClaims *auth.Claims
			next := http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				gotClaims = ClaimsFromContext(r.Context())
				w.WriteHeader(http.StatusOK)
			})
			rec := httptest.NewRecorder()
			AuthenticateSSE(testSecret, anyone(model.RoleUser))(next).ServeHTTP(rec, req)

			if rec.Code != tt.want {
				t.Fatalf("status = %d, want %d", rec.Code, tt.want)
			}
			if tt.want == http.StatusOK && (gotClaims == nil || gotClaims.UserID != userID) {
				t.Fatalf("claims not propagated: %+v", gotClaims)
			}
		})
	}
}

// The narrow SSE credential must not open the rest of the API.
func TestAuthenticate_SSETokenRejected(t *testing.T) {
	tok, err := auth.IssueSSEToken(testSecret, time.Hour, uuid.New(), model.RoleUser, 0)
	if err != nil {
		t.Fatalf("IssueSSEToken: %v", err)
	}
	req := httptest.NewRequest(http.MethodGet, "/", nil)
	req.Header.Set("Authorization", "Bearer "+tok)
	req.AddCookie(&http.Cookie{Name: SSECookieName, Value: tok})
	rec := httptest.NewRecorder()

	Authenticate(testSecret, anyone(model.RoleUser))(okHandler()).ServeHTTP(rec, req)

	if rec.Code != http.StatusUnauthorized {
		t.Fatalf("status = %d, want 401 — sse token reached a normal API route", rec.Code)
	}
}

func TestRequireAdmin_NonAdminForbidden(t *testing.T) {
	tok, err := auth.IssueAccessToken(testSecret, time.Hour, uuid.New(), model.RoleUser, 0)
	if err != nil {
		t.Fatalf("IssueAccessToken: %v", err)
	}
	req := httptest.NewRequest(http.MethodGet, "/", nil)
	req.Header.Set("Authorization", "Bearer "+tok)
	rec := httptest.NewRecorder()

	chain := Authenticate(testSecret, anyone(model.RoleUser))(RequireAdmin(okHandler()))
	chain.ServeHTTP(rec, req)

	if rec.Code != http.StatusForbidden {
		t.Fatalf("status = %d, want 403", rec.Code)
	}
}

func TestRequireAdmin_AdminPasses(t *testing.T) {
	tok, err := auth.IssueAccessToken(testSecret, time.Hour, uuid.New(), model.RoleAdmin, 0)
	if err != nil {
		t.Fatalf("IssueAccessToken: %v", err)
	}
	req := httptest.NewRequest(http.MethodGet, "/", nil)
	req.Header.Set("Authorization", "Bearer "+tok)
	rec := httptest.NewRecorder()

	chain := Authenticate(testSecret, anyone(model.RoleAdmin))(RequireAdmin(okHandler()))
	chain.ServeHTTP(rec, req)

	if rec.Code != http.StatusOK {
		t.Fatalf("status = %d, want 200", rec.Code)
	}
}

func TestRequireAdmin_NoClaimsInContextForbidden(t *testing.T) {
	req := httptest.NewRequest(http.MethodGet, "/", nil)
	rec := httptest.NewRecorder()

	RequireAdmin(okHandler()).ServeHTTP(rec, req)

	if rec.Code != http.StatusForbidden {
		t.Fatalf("status = %d, want 403", rec.Code)
	}
}

func TestClaimsFromContext_NilWhenAbsent(t *testing.T) {
	req := httptest.NewRequest(http.MethodGet, "/", nil)
	if got := ClaimsFromContext(req.Context()); got != nil {
		t.Fatalf("ClaimsFromContext = %+v, want nil", got)
	}
}

// ─── Fix #6: tokens are re-checked against the stored account ────────────────

func authRequest(t *testing.T, role model.Role, tokenVersion int64) *http.Request {
	t.Helper()
	tok, err := auth.IssueAccessToken(testSecret, time.Hour, uuid.New(), role, tokenVersion)
	if err != nil {
		t.Fatalf("IssueAccessToken: %v", err)
	}
	req := httptest.NewRequest(http.MethodGet, "/", nil)
	req.Header.Set("Authorization", "Bearer "+tok)
	return req
}

// A deactivated account keeps a valid signature for up to the token lifetime;
// the stored flag must win.
func TestAuthenticate_DeactivatedUserIsRejectedWithValidToken(t *testing.T) {
	sessions := &fakeSessions{state: model.UserSession{IsActive: false, Role: model.RoleAdmin}}
	rec := httptest.NewRecorder()
	Authenticate(testSecret, sessions)(okHandler()).ServeHTTP(rec, authRequest(t, model.RoleAdmin, 0))
	if rec.Code != http.StatusUnauthorized {
		t.Fatalf("status = %d, want 401 for a deactivated account", rec.Code)
	}
}

// A token issued before a role change, password change or deactivation carries
// the old generation and must stop working at once.
func TestAuthenticate_StaleTokenVersionIsRejected(t *testing.T) {
	sessions := &fakeSessions{state: model.UserSession{IsActive: true, Role: model.RoleUser, TokenVersion: 3}}
	chain := Authenticate(testSecret, sessions)(okHandler())

	rec := httptest.NewRecorder()
	chain.ServeHTTP(rec, authRequest(t, model.RoleUser, 2))
	if rec.Code != http.StatusUnauthorized {
		t.Fatalf("stale version: status = %d, want 401", rec.Code)
	}
	rec = httptest.NewRecorder()
	chain.ServeHTTP(rec, authRequest(t, model.RoleUser, 3))
	if rec.Code != http.StatusOK {
		t.Fatalf("current version: status = %d, want 200", rec.Code)
	}
}

// A demoted admin still holds a token that says "admin". The stored role
// decides, so RequireAdmin must refuse.
func TestRequireAdmin_UsesStoredRoleNotTheClaim(t *testing.T) {
	sessions := anyone(model.RoleUser)
	rec := httptest.NewRecorder()
	chain := Authenticate(testSecret, sessions)(RequireAdmin(okHandler()))
	chain.ServeHTTP(rec, authRequest(t, model.RoleAdmin, 0))
	if rec.Code != http.StatusForbidden {
		t.Fatalf("status = %d, want 403 for an admin claim on a demoted account", rec.Code)
	}
}

func TestAuthenticate_UnknownUserIs401AndLookupErrorIs500(t *testing.T) {
	rec := httptest.NewRecorder()
	gone := &fakeSessions{err: repository.ErrNotFound}
	Authenticate(testSecret, gone)(okHandler()).ServeHTTP(rec, authRequest(t, model.RoleUser, 0))
	if rec.Code != http.StatusUnauthorized {
		t.Fatalf("deleted account: status = %d, want 401", rec.Code)
	}

	rec = httptest.NewRecorder()
	broken := &fakeSessions{err: errors.New("db down")}
	Authenticate(testSecret, broken)(okHandler()).ServeHTTP(rec, authRequest(t, model.RoleUser, 0))
	if rec.Code != http.StatusInternalServerError {
		t.Fatalf("lookup failure: status = %d, want 500 (fail closed)", rec.Code)
	}
}

func TestAuthenticateSSE_DeactivatedUserIsRejected(t *testing.T) {
	sseToken, err := auth.IssueSSEToken(testSecret, time.Hour, uuid.New(), model.RoleUser, 0)
	if err != nil {
		t.Fatalf("IssueSSEToken: %v", err)
	}
	req := httptest.NewRequest(http.MethodGet, "/api/v1/events", nil)
	req.AddCookie(&http.Cookie{Name: SSECookieName, Value: sseToken})
	rec := httptest.NewRecorder()
	sessions := &fakeSessions{state: model.UserSession{IsActive: false, Role: model.RoleUser}}
	AuthenticateSSE(testSecret, sessions)(okHandler()).ServeHTTP(rec, req)
	if rec.Code != http.StatusUnauthorized {
		t.Fatalf("status = %d, want 401", rec.Code)
	}
}
