package handler

import (
	"context"
	"errors"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/google/uuid"

	"privasync/server/internal/model"
	"privasync/server/internal/repository"
)

type stubMountShares struct {
	shareStore
	grantID, userID uuid.UUID
	share           *model.Share
	err             error
}

func (s *stubMountShares) FindMountByGrant(_ context.Context, grantID, userID uuid.UUID) (*model.Share, error) {
	if grantID != s.grantID || userID != s.userID {
		return nil, repository.ErrNotFound
	}
	return s.share, s.err
}

type stubFileMountShares struct {
	fileShareStore
	stub *stubMountShares
}

func (s stubFileMountShares) FindMountByGrant(ctx context.Context, grantID, userID uuid.UUID) (*model.Share, error) {
	return s.stub.FindMountByGrant(ctx, grantID, userID)
}

// The mount permission boundary answers the same way on both handlers.
func TestMountResolutionFailures(t *testing.T) {
	env := newTestEnv(t)
	claims := createTestUser(t, env)
	grantID := uuid.New()
	past := time.Now().Add(-time.Hour)

	stub := &stubMountShares{grantID: grantID, userID: claims.UserID}
	env.shareH.shares = stub
	env.handler.shares = stubFileMountShares{stub: stub}

	endpoints := map[string]http.HandlerFunc{
		"MountStats":     env.shareH.MountStats,
		"MountArchive":   env.handler.MountArchive,
		"MountThumbnail": env.handler.MountThumbnail,
	}
	cases := []struct {
		name    string
		shareID string
		share   *model.Share
		err     error
		status  int
		code    string
		msg     string
	}{
		{"malformed id", "nope", nil, nil, http.StatusBadRequest, "INVALID_SHARE_ID", "invalid share id"},
		{"not the recipient", uuid.NewString(), nil, nil, http.StatusNotFound, "SHARE_NOT_FOUND", "share not found"},
		{"lookup failure", grantID.String(), nil, errors.New("boom"), http.StatusInternalServerError, "INTERNAL_ERROR", "internal error"},
		{"expired", grantID.String(), &model.Share{ExpiresAt: &past}, nil, http.StatusGone, "SHARE_EXPIRED", "share expired"},
	}
	for name, endpoint := range endpoints {
		for _, c := range cases {
			stub.share, stub.err = c.share, c.err
			req := withURLParams(reqWithClaims("GET", "/x?path=/a.zip", nil, claims), "shareID", c.shareID)
			w := httptest.NewRecorder()
			endpoint(w, req)
			body := w.Body.String()
			if w.Code != c.status || !strings.Contains(body, `"`+c.code+`"`) || !strings.Contains(body, `"`+c.msg+`"`) {
				t.Errorf("%s, %s: got %d %s, want %d %s", name, c.name, w.Code, body, c.status, c.code)
			}
		}
	}
}
