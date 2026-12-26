package handler

import (
	"bytes"
	"context"
	"net/http"
	"net/http/httptest"
	"testing"
)

func wantRefusal(t *testing.T, w *httptest.ResponseRecorder, status int, code string) {
	t.Helper()
	if w.Code != status {
		t.Fatalf("status = %d, want %d; body=%s", w.Code, status, w.Body.String())
	}
	assertCode(t, w, code)
}

// mountCall runs one mount endpoint as the recipient.
func mountCall(env *testEnv, h http.HandlerFunc, method string, share string, query, body string, who *userAndClaims, ifMatch string) *httptest.ResponseRecorder {
	r := reqWithClaims(method, "/shared-mounts/"+share+"/files"+query, bytes.NewBufferString(body), who.Claims)
	r = withURLParams(r, "shareID", share)
	if ifMatch != "" {
		r.Header.Set("If-Match", ifMatch)
	}
	w := httptest.NewRecorder()
	h(w, r)
	return w
}

func TestWritesBelowAFileAreRefused(t *testing.T) {
	env := newTestEnv(t)
	claims := createTestUser(t, env)
	root := createTestSyncRoot(t, env, claims.UserID, "root_"+uniqueSuffix())
	seedFile(t, env, claims, root, "/P", "a file")
	seedFile(t, env, claims, root, "/a.txt", "movable")
	seedFile(t, env, claims, root, "/d/b.txt", "in a folder")
	env.drainOutbox(t)

	call := func(h http.HandlerFunc, method, query, body string) *httptest.ResponseRecorder {
		r := reqWithClaims(method, "/sync-roots/"+root.ID.String()+"/files"+query, bytes.NewBufferString(body), claims)
		r = withURLParams(r, "rootID", root.ID.String())
		w := httptest.NewRecorder()
		h(w, r)
		return w
	}
	cases := map[string]func() *httptest.ResponseRecorder{
		"move file": func() *httptest.ResponseRecorder {
			return call(env.handler.MoveFile, http.MethodPatch, "", `{"op":"move","from":"/a.txt","to":"/P/c"}`)
		},
		"move folder": func() *httptest.ResponseRecorder {
			return call(env.handler.MoveFile, http.MethodPatch, "", `{"op":"move","from":"/d","to":"/P/x/d"}`)
		},
		"copy file": func() *httptest.ResponseRecorder {
			return call(env.handler.MoveFile, http.MethodPatch, "", `{"op":"copy","from":"/a.txt","to":"/P/c"}`)
		},
		"copy folder": func() *httptest.ResponseRecorder {
			return call(env.handler.MoveFile, http.MethodPatch, "", `{"op":"copy","from":"/d","to":"/P/d"}`)
		},
		"upload": func() *httptest.ResponseRecorder {
			return call(env.handler.UploadFile, http.MethodPut, "?path=/P/new", "bytes")
		},
		"directory": func() *httptest.ResponseRecorder {
			return call(env.handler.CreateDirectory, http.MethodPost, "", `{"path":"/P/dir"}`)
		},
	}
	for name, run := range cases {
		t.Run(name, func(t *testing.T) {
			wantRefusal(t, run(), http.StatusUnprocessableEntity, ErrParentNotDirectory)
			env.drainOutbox(t)
		})
	}

	t.Run("chunked upload", func(t *testing.T) {
		content := []byte("assembled")
		id := initUpload(t, env, claims, root.ID, "/P/big", len(content))
		r := reqWithClaims(http.MethodPut, "/chunks/0", bytes.NewReader(content), claims)
		r = withURLParams(r, "rootID", root.ID.String(), "uploadID", id.String(), "offset", "0")
		w := httptest.NewRecorder()
		env.uploadH.UploadChunk(w, r)
		completeUpload(env, claims, root, id, "")
		wantRefusal(t, completeUpload(env, claims, root, id, ""), http.StatusUnprocessableEntity, ErrParentNotDirectory)
	})

	var below int
	if err := env.pool.QueryRow(context.Background(),
		`SELECT count(*) FROM files WHERE sync_root_id = $1 AND path LIKE '/P/%'`, root.ID).Scan(&below); err != nil {
		t.Fatal(err)
	}
	if below != 0 {
		t.Errorf("%d rows below the file", below)
	}
}

func TestMountWritesBelowAFileAreRefused(t *testing.T) {
	env := newTestEnv(t)
	shareID, _, _, bob := writableMountWithFile(t, env, "/P")
	env.drainOutbox(t)
	id := shareID.String()

	wantRefusal(t, mountCall(env, env.shareH.UploadMountFile, http.MethodPut, id, "?path=/P/c", "x", bob, ""),
		http.StatusUnprocessableEntity, ErrParentNotDirectory)
	wantRefusal(t, mountCall(env, env.shareH.CreateMountDirectory, http.MethodPost, id, "", `{"path":"/P/d"}`, bob, ""),
		http.StatusUnprocessableEntity, ErrParentNotDirectory)
}

func TestUploadOntoAFolderIsRefused(t *testing.T) {
	env := newTestEnv(t)
	claims := createTestUser(t, env)
	root := createTestSyncRoot(t, env, claims.UserID, "root_"+uniqueSuffix())
	seedFile(t, env, claims, root, "/d/b.txt", "x")
	env.drainOutbox(t)

	for _, ifMatch := range []string{"", "-1", "0"} {
		r := reqWithClaims(http.MethodPut, "/files?path=/d", bytes.NewBufferString("bytes"), claims)
		r = withURLParams(r, "rootID", root.ID.String())
		if ifMatch != "" {
			r.Header.Set("If-Match", ifMatch)
		}
		w := httptest.NewRecorder()
		env.handler.UploadFile(w, r)
		wantRefusal(t, w, http.StatusUnprocessableEntity, ErrPathIsDirectory)
	}
	row, err := env.files.FindByPath(context.Background(), root.ID, "/d")
	if err != nil || !row.IsDir {
		t.Fatalf("/d = %+v, %v; want the folder untouched", row, err)
	}
}

func TestMountShareRootCannotBeUploadedTo(t *testing.T) {
	env := newTestEnv(t)
	shareID, rootID, _, bob := writableMountWithFile(t, env, "/a.txt")
	env.drainOutbox(t)

	for _, q := range []string{"?path=/", "?path=.", "?path=/a.txt/.."} {
		wantRefusal(t, mountCall(env, env.shareH.UploadMountFile, http.MethodPut, shareID.String(), q, "x", bob, "-1"),
			http.StatusForbidden, ErrMountRootLocked)
	}
	// Also when the folder itself is gone: nothing may take its name.
	if _, err := env.pool.Exec(context.Background(),
		`DELETE FROM files WHERE sync_root_id = $1 AND path LIKE '/2024%'`, rootID); err != nil {
		t.Fatal(err)
	}
	wantRefusal(t, mountCall(env, env.shareH.UploadMountFile, http.MethodPut, shareID.String(), "?path=/", "x", bob, ""),
		http.StatusForbidden, ErrMountRootLocked)
}
