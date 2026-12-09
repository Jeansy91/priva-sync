package handler

import (
	"sort"
	"sync/atomic"

	"github.com/google/uuid"
)

// maxTokensPerUser bounds the in-memory grants one user may hold per token
// kind; beyond it the user's oldest grants are dropped.
const maxTokensPerUser = 256

// mountGrant ties a token minted through a Shared Mount to the recipient's
// grant. The token itself names the giver's storage, so without this link it
// would outlive the grant it was minted under; with it every use re-resolves
// the grant the way a mount request does. The zero value means "own root".
type mountGrant struct {
	GrantID     uuid.UUID // the recipient's mount anchor (share_grants.id)
	RecipientID uuid.UUID // who minted the token
}

func (m mountGrant) isMount() bool { return m.GrantID != uuid.Nil }

// capOwner picks whose budget a token counts against: the user who asked for
// it. For a mount that is the recipient, not the giver whose storage it names,
// so a recipient can only displace its own tokens and never the giver's.
func capOwner(storageOwner uuid.UUID, m mountGrant) uuid.UUID {
	if m.isMount() {
		return m.RecipientID
	}
	return storageOwner
}

// firstMount returns the optional mountGrant argument of a mint function.
func firstMount(m []mountGrant) mountGrant {
	if len(m) == 0 {
		return mountGrant{}
	}
	return m[0]
}

// tokenSeq orders grants by mint time independent of clock resolution.
var tokenSeq atomic.Uint64

// evictOldestForUser trims m to at most maxTokensPerUser grants of owner,
// oldest first. The caller holds the map's lock.
func evictOldestForUser[G any](m map[string]G, owner uuid.UUID, ownerOf func(G) uuid.UUID, seqOf func(G) uint64) {
	type entry struct {
		token string
		seq   uint64
	}
	var mine []entry
	for t, g := range m {
		if ownerOf(g) == owner {
			mine = append(mine, entry{t, seqOf(g)})
		}
	}
	if len(mine) <= maxTokensPerUser {
		return
	}
	sort.Slice(mine, func(i, j int) bool { return mine[i].seq < mine[j].seq })
	for _, e := range mine[:len(mine)-maxTokensPerUser] {
		delete(m, e.token)
	}
}
