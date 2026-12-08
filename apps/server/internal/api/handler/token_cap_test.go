package handler

import (
	"testing"

	"github.com/google/uuid"
)

func TestMintTokens_CappedPerUserOldestDropped(t *testing.T) {
	user, other, root := uuid.New(), uuid.New(), uuid.New()
	otherDL := mintDownloadToken(other, root, "")

	kinds := []struct {
		name   string
		mint   func() string
		lookup func(string) bool
	}{
		{"download", func() string { return mintDownloadToken(user, root, "") },
			func(s string) bool { _, ok := lookupDownloadToken(s); return ok }},
		{"media", func() string { return mintMediaStreamToken(user, root, "/a") },
			func(s string) bool { _, ok := lookupMediaStreamToken(s); return ok }},
		{"office", func() string { return mintOfficeDocToken(user, root, "/a") },
			func(s string) bool { _, ok := lookupOfficeDocToken(s); return ok }},
	}
	for _, k := range kinds {
		var tokens []string
		for i := 0; i < maxTokensPerUser+44; i++ {
			tokens = append(tokens, k.mint())
		}
		if k.lookup(tokens[0]) {
			t.Errorf("%s: oldest token still valid after exceeding the cap", k.name)
		}
		if !k.lookup(tokens[len(tokens)-1]) || !k.lookup(tokens[44]) {
			t.Errorf("%s: the newest %d tokens must stay valid", k.name, maxTokensPerUser)
		}
	}
	if _, ok := lookupDownloadToken(otherDL); !ok {
		t.Errorf("another user's token was evicted")
	}
}
