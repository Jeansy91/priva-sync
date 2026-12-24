package handler

import (
	"encoding/base64"
	"encoding/hex"
	"io/fs"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"strings"
	"testing"

	"lukechampine.com/blake3"
)

func countFiles(t *testing.T, dir string) int {
	t.Helper()
	n := 0
	err := filepath.WalkDir(dir, func(_ string, d fs.DirEntry, err error) error {
		if err == nil && !d.IsDir() {
			n++
		}
		return err
	})
	if err != nil {
		t.Fatalf("walk: %v", err)
	}
	return n
}

// A malformed If-Match is a 400 on every mutation that reads it, but the error
// code differs between the direct and the upload-session family.
func TestMalformedIfMatch(t *testing.T) {
	env := newTestEnv(t)
	claims := createTestUser(t, env)
	root := createTestSyncRoot(t, env, claims.UserID, "root_ifmatch")
	uploadHelper(t, env, claims, root, "/a.txt", "base", nil)

	check := func(name string, w *httptest.ResponseRecorder, code string) {
		t.Helper()
		body := w.Body.String()
		if w.Code != http.StatusBadRequest || !strings.Contains(body, `"`+code+`"`) ||
			!strings.Contains(body, `"invalid If-Match header"`) {
			t.Errorf("%s: got %d %s, want 400 %s", name, w.Code, body, code)
		}
	}

	r := withURLParams(reqWithClaims(http.MethodPut, "/x?path=/a.txt", strings.NewReader("new"), claims),
		"rootID", root.ID.String())
	r.Header.Set("If-Match", "abc")
	w := httptest.NewRecorder()
	env.handler.UploadFile(w, r)
	check("UploadFile", w, "INVALID_REQUEST_BODY")

	id := initUpload(t, env, claims, root.ID, "/b.txt", 3)
	cr := withURLParams(reqWithClaims(http.MethodPut, "/x", strings.NewReader("new"), claims),
		"rootID", root.ID.String(), "uploadID", id.String(), "offset", "0")
	cr.ContentLength = 3
	cw := httptest.NewRecorder()
	env.uploadH.UploadChunk(cw, cr)
	if cw.Code != http.StatusOK {
		t.Fatalf("chunk: %d %s", cw.Code, cw.Body.String())
	}
	r = withURLParams(reqWithClaims(http.MethodPost, "/x", nil, claims),
		"rootID", root.ID.String(), "uploadID", id.String())
	r.Header.Set("If-Match", "abc")
	w = httptest.NewRecorder()
	env.uploadH.CompleteUpload(w, r)
	check("CompleteUpload", w, "UPLOAD_FIELDS_REQUIRED")

	hash := blake3.Sum256([]byte("new"))
	body := applyBody("/a.txt", hex.EncodeToString(hash[:]),
		`[{"data":"`+base64.StdEncoding.EncodeToString([]byte("new"))+`"}]`)
	r = withURLParams(reqWithClaims(http.MethodPost, "/x", strings.NewReader(body), claims),
		"rootID", root.ID.String())
	r.Header.Set("If-Match", "abc")
	before := countFiles(t, env.storDir)
	w = httptest.NewRecorder()
	env.deltaH.DeltaApply(w, r)
	check("DeltaApply", w, "UPLOAD_FIELDS_REQUIRED")
	if after := countFiles(t, env.storDir); after != before {
		t.Errorf("DeltaApply left staging behind: %d files before, %d after", before, after)
	}
}
