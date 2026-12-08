package handler

import (
	"context"
	"net/http/httptest"
	"testing"
	"time"

	"github.com/golang-jwt/jwt/v5"
	"github.com/google/uuid"

	"privasync/server/internal/api/middleware"
	"privasync/server/internal/auth"
	"privasync/server/internal/sse"
)

func TestSSEStream_EndsWhenTokenExpires(t *testing.T) {
	h := NewSSEHandler(sse.NewHub())
	claims := &auth.Claims{
		RegisteredClaims: jwt.RegisteredClaims{ExpiresAt: jwt.NewNumericDate(time.Now().Add(2 * time.Second))},
		UserID:           uuid.New(),
		TokenType:        auth.TokenTypeSSE,
	}
	r := httptest.NewRequest("GET", "/api/v1/events", nil)
	r = r.WithContext(context.WithValue(r.Context(), middleware.ContextKeyClaims, claims))

	done := make(chan struct{})
	go func() {
		h.Stream(httptest.NewRecorder(), r)
		close(done)
	}()
	select {
	case <-done:
	case <-time.After(5 * time.Second):
		t.Fatal("stream still open after token expiry")
	}
}
