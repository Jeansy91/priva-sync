package sync

import (
	"strings"
	"testing"
)

// Copies of one path made within one second, also concurrently, get their own
// names.
func TestBuildConflictPath_NeverRepeats(t *testing.T) {
	const n = 200
	got := make(chan string, n)
	for range n {
		go func() { got <- buildConflictPath("/d/a.txt") }()
	}
	seen := map[string]bool{}
	for range n {
		p := <-got
		if seen[p] || !IsConflictCopyOf(p, "/d/a.txt") {
			t.Fatalf("name %q repeated or malformed", p)
		}
		seen[p] = true
	}
}

func TestIsConflictCopyOf(t *testing.T) {
	for _, orig := range []string{
		"/a.txt", "/d/report.final.pdf", "/d/noext", "/.env",
		"/d/" + strings.Repeat("ä", 120) + ".txt",
		"/d/x." + strings.Repeat("y", 200),
	} {
		if got := buildConflictPath(orig); !IsConflictCopyOf(got, orig) {
			t.Errorf("%q: copy %q not recognised", orig, got)
		}
	}
	for _, other := range []string{
		"/d/a.txt", "/d/b.conflict-20260101T000000.txt", "/x/a.conflict-20260101T000000.txt",
		"/d/a.conflict-20260101T000000.md", "/d/a.conflict-x.txt", "/d/a.conflict-20260101T000000x.txt",
	} {
		if IsConflictCopyOf(other, "/d/a.txt") {
			t.Errorf("%q taken for a copy of /d/a.txt", other)
		}
	}
}
