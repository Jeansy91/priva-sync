package handler

import (
	"context"
	"encoding/hex"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"privasync/server/internal/auth"
	"privasync/server/internal/model"
	"privasync/server/internal/thumbnail"
)

type thumbFixture struct {
	env  *testEnv
	do   func(path, query string) *httptest.ResponseRecorder
	seed func(path, content string) *model.File
	disk func(path string) string
	root *model.SyncRoot
}

func newThumbFixture(t *testing.T) thumbFixture {
	t.Helper()
	env := newTestEnv(t)
	claims := createTestUser(t, env)
	root := createTestSyncRoot(t, env, claims.UserID, "thumbfmt")
	return thumbFixture{
		env:  env,
		root: root,
		do: func(path, query string) *httptest.ResponseRecorder {
			r := reqWithClaims("GET", "/x?path="+path+query, nil, claims)
			r = withURLParams(r, "rootID", root.ID.String())
			w := httptest.NewRecorder()
			env.handler.Thumbnail(w, r)
			return w
		},
		seed: func(path, content string) *model.File {
			return seedFile(t, env, claims, root, path, content)
		},
		disk: func(path string) string {
			return filepath.Join(env.storDir, claims.UserID.String(), root.ID.String(), path)
		},
	}
}

func wantThumbError(t *testing.T, name string, w *httptest.ResponseRecorder, status int, code, msg string) {
	t.Helper()
	body := w.Body.String()
	if w.Code != status || !strings.Contains(body, `"`+code+`"`) || !strings.Contains(body, `"`+msg+`"`) {
		t.Errorf("%s: got %d %s, want %d %s %q", name, w.Code, body, status, code, msg)
	}
}

// failingTools puts converters on PATH that exist but always fail.
func failingTools(t *testing.T) {
	t.Helper()
	dir := t.TempDir()
	for _, name := range []string{"ffmpeg", "pdftoppm", "heif-convert", "bsdtar"} {
		if err := os.WriteFile(filepath.Join(dir, name), []byte("#!/bin/sh\nexit 1\n"), 0o755); err != nil {
			t.Fatalf("write %s: %v", name, err)
		}
	}
	t.Setenv("PATH", dir)
}

var thumbVideoExts = []string{".mp4", ".webm", ".mov", ".m4v", ".ogv"}

func TestThumbnail_MissingToolPerFormat(t *testing.T) {
	f := newThumbFixture(t)
	t.Setenv("PATH", t.TempDir())

	cases := map[string]string{
		".pdf":  "pdf thumbnails require pdftoppm",
		".heic": "heic thumbnails require heif-convert",
		".HEIF": "heic thumbnails require heif-convert",
		".cbr":  "cbr thumbnails require bsdtar",
	}
	for _, ext := range thumbVideoExts {
		cases[ext] = "video thumbnails require ffmpeg"
	}
	for ext, msg := range cases {
		file := f.seed("/a"+ext, "junk")
		// The tool check wins over the size cap.
		if _, err := f.env.pool.Exec(context.Background(),
			`UPDATE files SET size = $2 WHERE id = $1`, file.ID, int64(1)<<40); err != nil {
			t.Fatalf("set size: %v", err)
		}
		wantThumbError(t, ext, f.do("/a"+ext, ""), http.StatusUnsupportedMediaType, "UNSUPPORTED_THUMB_FORMAT", msg)
	}
}

// Every renderable extension has its own size cap and failure message.
func TestThumbnail_SizeCapAndRenderFailurePerFormat(t *testing.T) {
	f := newThumbFixture(t)
	failingTools(t)

	const mib = int64(1) << 20
	type format struct {
		limit int64
		msg   string
	}
	cases := map[string]format{
		".pdf":  {200 * mib, "pdf decode failed"},
		".3mf":  {256 * mib, "3mf has no embedded thumbnail"},
		".stl":  {100 * mib, "mesh render failed"},
		".obj":  {100 * mib, ""},
		".ply":  {100 * mib, "mesh render failed"},
		".heic": {100 * mib, "heic decode failed"},
		".heif": {100 * mib, "heic decode failed"},
		".cbz":  {512 * mib, "comic extract failed"},
		".cbr":  {512 * mib, "comic extract failed"},
	}
	for _, ext := range thumbVideoExts {
		cases[ext] = format{2048 * mib, "video decode failed"}
	}
	for _, ext := range []string{".jpg", ".jpeg", ".png", ".gif", ".tif", ".tiff", ".webp", ".PNG"} {
		cases[ext] = format{100 * mib, "image decode failed"}
	}
	for ext, c := range cases {
		file := f.seed("/a"+ext, "junk")
		setSize := func(n int64) {
			if _, err := f.env.pool.Exec(context.Background(),
				`UPDATE files SET size = $2 WHERE id = $1`, file.ID, n); err != nil {
				t.Fatalf("set size: %v", err)
			}
		}
		setSize(c.limit + 1)
		wantThumbError(t, ext+" over cap", f.do("/a"+ext, ""), http.StatusUnsupportedMediaType,
			"UNSUPPORTED_THUMB_FORMAT", "source too large for a thumbnail")
		// An OBJ without faces renders as a blank image instead of failing (and
		// would be cached for every file with the same bytes): only pin its cap.
		if c.msg == "" {
			continue
		}
		// At the cap the source is opened, where bytes of another size than
		// the row's are refused: past the size gate, but not rendered.
		setSize(c.limit)
		wantThumbError(t, ext+" at cap", f.do("/a"+ext, ""), http.StatusNotFound,
			"FILE_NOT_FOUND", "file not found")
		setSize(int64(len("junk")))
		wantThumbError(t, ext+" render failure", f.do("/a"+ext, ""), http.StatusUnsupportedMediaType,
			"UNSUPPORTED_THUMB_FORMAT", c.msg)
	}
}

func TestThumbnail_UnsupportedAndUnreadableSource(t *testing.T) {
	f := newThumbFixture(t)
	f.seed("/a.bin", "junk")
	wantThumbError(t, "unsupported", f.do("/a.bin", ""), http.StatusUnsupportedMediaType,
		"UNSUPPORTED_THUMB_FORMAT", "format not supported for thumbnails")

	// The row exists but the bytes are gone.
	f.seed("/gone.png", "junk")
	if err := os.Remove(f.disk("gone.png")); err != nil {
		t.Fatalf("remove: %v", err)
	}
	wantThumbError(t, "image without bytes", f.do("/gone.png", ""), http.StatusNotFound,
		"FILE_NOT_FOUND", "file not found")
}

func TestThumbnail_SVGHeaders(t *testing.T) {
	f := newThumbFixture(t)
	f.seed("/a.SVG", "<svg/>")
	w := f.do("/a.SVG", "")
	if w.Code != http.StatusOK || w.Body.String() != "<svg/>" ||
		w.Header().Get("Content-Type") != "image/svg+xml" ||
		w.Header().Get("Cache-Control") != "private, max-age=86400" || w.Header().Get("ETag") != "" {
		t.Errorf("got %d %q %v", w.Code, w.Body.String(), w.Header())
	}
}

// Size and fit are normalised into both the ETag and the cache file name.
func TestThumbnail_CacheKeyAndHeaders(t *testing.T) {
	f := newThumbFixture(t)
	file := f.seed("/a.png", string(smallPNG(t)))
	hash := hex.EncodeToString(file.ContentHash)
	cacheDir := filepath.Join(f.env.storDir, "thumbs", thumbnail.CacheVersion, f.root.UserID.String(), f.root.ID.String())

	for _, c := range []struct{ query, size, fit string }{
		{"", "256", "square"},
		{"&size=9999&fit=CONTAIN", "512", "contain"},
		{"&size=-1&fit=other", "256", "square"},
		{"&size=abc", "256", "square"},
		{"&size=40", "40", "square"},
	} {
		w := f.do("/a.png", c.query)
		etag := `"` + thumbnail.CacheVersion + "-" + hash + "-" + c.size + "-" + c.fit + `-png"`
		if w.Code != http.StatusOK || w.Header().Get("ETag") != etag ||
			w.Header().Get("Content-Type") != "image/png" ||
			w.Header().Get("Cache-Control") != "private, max-age=0, must-revalidate" {
			t.Errorf("%q: got %d %v, want ETag %s", c.query, w.Code, w.Header(), etag)
		}
		if _, err := os.Stat(filepath.Join(cacheDir, hash+"_"+c.size+"_"+c.fit+".png")); err != nil {
			t.Errorf("%q: cache file: %v", c.query, err)
		}
	}
}

// Neither an entry of an earlier cache version nor a client copy validated by
// its old ETag may survive.
func TestThumbnail_EarlierCacheVersionIsNotReused(t *testing.T) {
	f := newThumbFixture(t)
	file := f.seed("/a.png", string(smallPNG(t)))
	hash := hex.EncodeToString(file.ContentHash)
	stale := "\x89PNG\r\n\x1a\nstale"
	oldDir := filepath.Join(f.env.storDir, "thumbs", "v2", f.root.UserID.String(), f.root.ID.String())
	if err := os.MkdirAll(oldDir, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(oldDir, hash+"_256_square.png"), []byte(stale), 0o644); err != nil {
		t.Fatal(err)
	}

	r := reqWithClaims("GET", "/x?path=/a.png", nil, &auth.Claims{UserID: f.root.UserID})
	r.Header.Set("If-None-Match", `"`+hash+`-256-square-png"`)
	w, _ := fetch(f.env.handler.Thumbnail, withURLParams(r, "rootID", f.root.ID.String()))
	if w.Code != http.StatusOK || w.Body.String() == stale {
		t.Errorf("got %d %q", w.Code, w.Body.String())
	}
}
