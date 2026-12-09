package handler

import (
	"bytes"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
)

func TestSanitizePath_EnforcesCentralLimits(t *testing.T) {
	tooDeep := strings.Repeat("/a", 129)
	okDeep := strings.Repeat("/a", 128)
	cases := []struct {
		name string
		in   string
		ok   bool
	}{
		{"plain", "/docs/a.txt", true},
		{"dots in name", "/Super Mario Bros..nes", true},
		{"max depth", okDeep, true},
		{"too deep", tooDeep, false},
		{"segment 255", "/" + strings.Repeat("x", 255), true},
		{"segment 256", "/" + strings.Repeat("x", 256), false},
		{"total too long", "/" + strings.Repeat("ab/", 1500), false},
		{"NUL", "/a\x00b", false},
		{"newline", "/a\nb", false},
		{"DEL", "/a\x7fb", false},
		{"invalid utf8", "/a\xffb", false},
		{"reserved trash", "/.trash/x", false},
		{"reserved trash root", ".trash", false},
		{"trash deeper is fine", "/docs/.trash", true},
		{"reserved staging", "/a.txt.staging-0b7f1f0e-6c1b-4a54-9d4a-5c2f2f6c1e11", false},
		{"staging-like name", "/a.staging-notauuid", true},
		{"reserved tmp", "/d/.tmp-123", false},
	}
	for _, c := range cases {
		got, err := sanitizePath(c.in)
		if c.ok && err != nil {
			t.Errorf("%s: unexpected error %v (got %q)", c.name, err, got)
		}
		if !c.ok && err == nil {
			t.Errorf("%s: expected an error, got %q", c.name, got)
		}
	}
}

// A very deep path on the directory endpoint is a 400 before anything is
// materialised.
func TestCreateDirectory_RejectsOverlongAndDeepPaths(t *testing.T) {
	env := newTestEnv(t)
	claims := createTestUser(t, env)
	root := createTestSyncRoot(t, env, claims.UserID, "root1")

	for _, p := range []string{strings.Repeat("/a", 5000), "/.trash/x"} {
		body := `{"path":"` + p + `"}`
		r := reqWithClaims(http.MethodPost, "/sync-roots/"+root.ID.String()+"/directories", bytes.NewBufferString(body), claims)
		r = withURLParams(r, "rootID", root.ID.String())
		w := httptest.NewRecorder()
		env.handler.CreateDirectory(w, r)
		if w.Code != http.StatusBadRequest {
			t.Fatalf("path len %d: status = %d, want 400; body=%s", len(p), w.Code, w.Body.String())
		}
		assertCode(t, w, ErrInvalidPath)
	}
}
