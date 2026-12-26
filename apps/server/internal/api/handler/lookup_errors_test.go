package handler

import (
	"errors"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/google/uuid"

	"privasync/server/internal/auth"
)

// A failed lookup is not a missing thing: a client takes 404 on a delete as
// done.
func TestLookupFailures_AreNot404(t *testing.T) {
	boom := errors.New("database is gone")
	rootID := uuid.NewString()
	claims := &auth.Claims{UserID: uuid.New()}

	cases := map[string]struct {
		env    fileErrEnv
		method string
		call   func(*FileHandler) http.HandlerFunc
	}{
		"sync root": {
			fileErrEnv{syncRoots: fakeSyncRootStore{errOn: map[string]error{"GetSyncRoot": boom}}},
			"GET", func(h *FileHandler) http.HandlerFunc { return h.DownloadFile },
		},
		"download": {
			fileErrEnv{files: fakeFileStore{errOn: map[string]error{"FindByPath": boom}}},
			"GET", func(h *FileHandler) http.HandlerFunc { return h.DownloadFile },
		},
		"delete": {
			fileErrEnv{files: fakeFileStore{errOn: map[string]error{"FindByPath": boom}}},
			"DELETE", func(h *FileHandler) http.HandlerFunc { return h.DeleteFile },
		},
	}
	for name, c := range cases {
		r := reqWithClaims(c.method, "/x?path=/a.txt", nil, claims)
		w := httptest.NewRecorder()
		c.call(c.env.handler())(w, withURLParams(r, "rootID", rootID))
		if w.Code != http.StatusInternalServerError || !strings.Contains(w.Body.String(), ErrInternal) {
			t.Errorf("%s: %d %s", name, w.Code, w.Body)
		}
	}
}
