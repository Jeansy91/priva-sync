package handler

import (
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/google/uuid"

	"privasync/server/internal/officedoc"
)

// Every {rootID} endpoint answers a malformed id with 400 and a root the
// caller cannot resolve with 404.
func TestSyncRootCheck(t *testing.T) {
	env := newTestEnv(t, officedoc.Config{URL: "http://docs.test", JWTSecret: "s", CallbackSecret: "c"})
	claims := createTestUser(t, env)

	endpoints := map[string]http.HandlerFunc{
		"ListArchive":          env.handler.ListArchive,
		"ListConflicts":        env.handler.ListConflicts,
		"DeltaRequest":         env.deltaH.DeltaRequest,
		"DeltaApply":           env.deltaH.DeltaApply,
		"MintDownloadToken":    env.handler.MintDownloadToken,
		"ListFiles":            env.handler.ListFiles,
		"DirectoryStats":       env.handler.DirectoryStats,
		"GetChanges":           env.handler.GetChanges,
		"FilesStat":            env.handler.FilesStat,
		"UploadFile":           env.handler.UploadFile,
		"CreateDirectory":      env.handler.CreateDirectory,
		"DownloadFile":         env.handler.DownloadFile,
		"SearchFiles":          env.handler.SearchFiles,
		"MintMediaStreamToken": env.handler.MintMediaStreamToken,
		"OfficeConfig":         env.handler.OfficeConfig,
		"ListSharesByRoot":     env.shareH.ListSharesByRoot,
		"ShareAccess":          env.shareH.ShareAccess,
		"UpsertPublicLink":     env.shareH.UpsertPublicLink,
		"DeletePublicLinkAll":  env.shareH.DeletePublicLinkAll,
		"CreatePublicLink":     env.shareH.CreatePublicLink,
		"DeletePublicLink":     env.shareH.DeletePublicLink,
		"Thumbnail":            env.handler.Thumbnail,
		"ListTrash":            env.handler.ListTrash,
		"InitUpload":           env.uploadH.InitUpload,
	}
	cases := []struct {
		rootID string
		status int
		code   string
		msg    string
	}{
		{"not-a-uuid", http.StatusBadRequest, "INVALID_ROOT_ID", "invalid root id"},
		{uuid.NewString(), http.StatusNotFound, "SYNC_ROOT_NOT_FOUND", "sync root not found"},
	}
	for name, endpoint := range endpoints {
		for _, c := range cases {
			req := withURLParams(reqWithClaims("POST", "/x", strings.NewReader(""), claims), "rootID", c.rootID)
			w := httptest.NewRecorder()
			endpoint(w, req)
			body := w.Body.String()
			if w.Code != c.status || !strings.Contains(body, `"`+c.code+`"`) || !strings.Contains(body, `"`+c.msg+`"`) {
				t.Errorf("%s(%s): got %d %s, want %d %s %q", name, c.rootID, w.Code, body, c.status, c.code, c.msg)
			}
		}
	}
}

// PurgeTrash and CompleteUpload validate the second id before looking up the
// root, so a malformed one wins over an unknown root.
func TestSecondIDCheckedBeforeSyncRootLookup(t *testing.T) {
	env := newTestEnv(t)
	claims := createTestUser(t, env)

	for name, c := range map[string]struct {
		endpoint http.HandlerFunc
		param    string
		code     string
	}{
		"PurgeTrash":     {env.handler.PurgeTrash, "fileID", "INVALID_FILE_ID"},
		"CompleteUpload": {env.uploadH.CompleteUpload, "uploadID", "INVALID_UPLOAD_ID"},
	} {
		req := withURLParams(reqWithClaims("POST", "/x", nil, claims),
			"rootID", uuid.NewString(), c.param, "not-a-uuid")
		w := httptest.NewRecorder()
		c.endpoint(w, req)
		if w.Code != http.StatusBadRequest || !strings.Contains(w.Body.String(), `"`+c.code+`"`) {
			t.Errorf("%s: got %d %s, want 400 %s", name, w.Code, w.Body.String(), c.code)
		}
	}
}
