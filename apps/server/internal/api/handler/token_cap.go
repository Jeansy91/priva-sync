package handler

import (
	"sort"
	"sync/atomic"

	"github.com/google/uuid"
)

// maxTokensPerUser bounds the in-memory grants one user may hold per token
// kind; beyond it the user's oldest grants are dropped.
const maxTokensPerUser = 256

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
