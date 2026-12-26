package handler

import (
	"context"
	"errors"
	"net/http"
	"strings"
	"time"

	"github.com/go-chi/chi/v5"
	"github.com/google/uuid"

	"privasync/server/internal/api/middleware"
	"privasync/server/internal/repository"
)

// mountGrantOf names the recipient grant a mount request runs under, for
// tokens minted on its behalf (see mountGrant).
func mountGrantOf(r *http.Request) mountGrant {
	grantID, err := uuid.Parse(chi.URLParam(r, "shareID"))
	if err != nil {
		return mountGrant{}
	}
	return mountGrant{GrantID: grantID, RecipientID: middleware.ClaimsFromContext(r.Context()).UserID}
}

// mountGrantStillValid re-resolves, at use time, the grant a mount-minted token
// was issued under -- the same checks resolveMount applies to every mount
// request: the grant exists for that recipient, its owner is active, it has not
// expired, and the token's path still lies inside the share. Tokens of own
// roots (zero mountGrant) pass: owning the root is the permission there.
//
// Without it a download, media or office-preview token kept working for its
// whole lifetime after the share, the grant or the giver's account was gone.
func (h *FileHandler) mountGrantStillValid(ctx context.Context, m mountGrant, rootID uuid.UUID, p string) (bool, error) {
	if !m.isMount() {
		return true, nil
	}
	share, err := h.shares.FindMountByGrant(ctx, m.GrantID, m.RecipientID)
	if errors.Is(err, repository.ErrNotFound) {
		return false, nil
	}
	if err != nil {
		return false, err
	}
	if share.ExpiresAt != nil && time.Now().After(*share.ExpiresAt) {
		return false, nil
	}
	if share.SyncRootID == nil || *share.SyncRootID != rootID {
		return false, nil
	}
	base := strings.TrimSuffix(share.Path, "/")
	return p == share.Path || p == base || strings.HasPrefix(p, base+"/"), nil
}
