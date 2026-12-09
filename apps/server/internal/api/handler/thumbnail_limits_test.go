package handler

import (
	"archive/zip"
	"bytes"
	"context"
	"encoding/binary"
	"hash/crc32"
	"image"
	"image/png"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"testing"
	"time"
)

func smallPNG(t *testing.T) []byte {
	t.Helper()
	var b bytes.Buffer
	if err := png.Encode(&b, image.NewRGBA(image.Rect(0, 0, 32, 32))); err != nil {
		t.Fatalf("encode png: %v", err)
	}
	return b.Bytes()
}

// pngBomb is a tiny PNG whose header declares 100000x100000 pixels.
func pngBomb() []byte {
	chunk := func(typ string, data []byte) []byte {
		var b bytes.Buffer
		_ = binary.Write(&b, binary.BigEndian, uint32(len(data)))
		b.WriteString(typ)
		b.Write(data)
		_ = binary.Write(&b, binary.BigEndian, crc32.ChecksumIEEE(append([]byte(typ), data...)))
		return b.Bytes()
	}
	ihdr := make([]byte, 13)
	binary.BigEndian.PutUint32(ihdr[0:], 100000)
	binary.BigEndian.PutUint32(ihdr[4:], 100000)
	ihdr[8], ihdr[9] = 8, 2
	var bomb bytes.Buffer
	bomb.WriteString("\x89PNG\r\n\x1a\n")
	bomb.Write(chunk("IHDR", ihdr))
	bomb.Write(chunk("IEND", nil))
	return bomb.Bytes()
}

// A cached thumbnail (and a matching ETag) is served without touching the
// source: the original is destroyed on disk and the answer is still 200/304.
func TestThumbnail_CacheAndETagAreChecked_BeforeDecoding(t *testing.T) {
	env := newTestEnv(t)
	claims := createTestUser(t, env)
	root := createTestSyncRoot(t, env, claims.UserID, "thumbcache")
	seedFile(t, env, claims, root, "/pic.png", string(smallPNG(t)))

	do := func(inm string) *httptest.ResponseRecorder {
		r := reqWithClaims("GET", "/sync-roots/"+root.ID.String()+"/files/thumbnail?path=/pic.png&size=64", nil, claims)
		r = withURLParams(r, "rootID", root.ID.String())
		if inm != "" {
			r.Header.Set("If-None-Match", inm)
		}
		w := httptest.NewRecorder()
		env.handler.Thumbnail(w, r)
		return w
	}

	first := do("")
	if first.Code != http.StatusOK {
		t.Fatalf("first render: %d %s", first.Code, first.Body.String())
	}
	etag := first.Header().Get("ETag")
	if etag == "" {
		t.Fatal("missing ETag")
	}

	// Destroy the source: anything that decodes it again fails.
	src := filepath.Join(env.storDir, claims.UserID.String(), root.ID.String(), "pic.png")
	if err := os.WriteFile(src, []byte("not an image"), 0o644); err != nil {
		t.Fatalf("overwrite source: %v", err)
	}

	if w := do(""); w.Code != http.StatusOK || !bytes.Equal(w.Body.Bytes(), first.Body.Bytes()) {
		t.Fatalf("cache hit expected, got %d (%d bytes)", w.Code, w.Body.Len())
	}
	if w := do(etag); w.Code != http.StatusNotModified {
		t.Fatalf("matching ETag must give 304, got %d", w.Code)
	}
}

// The booked size caps the source before any read.
func TestThumbnail_SourceOverSizeCapIsRejected(t *testing.T) {
	env := newTestEnv(t)
	claims := createTestUser(t, env)
	root := createTestSyncRoot(t, env, claims.UserID, "thumbbig")
	f := seedFile(t, env, claims, root, "/pic.png", string(smallPNG(t)))
	if _, err := env.pool.Exec(context.Background(),
		`UPDATE files SET size = $2 WHERE id = $1`, f.ID, int64(thumbMaxImageBytes)+1); err != nil {
		t.Fatalf("set size: %v", err)
	}

	r := reqWithClaims("GET", "/sync-roots/"+root.ID.String()+"/files/thumbnail?path=/pic.png&size=64", nil, claims)
	r = withURLParams(r, "rootID", root.ID.String())
	w := httptest.NewRecorder()
	env.handler.Thumbnail(w, r)
	if w.Code != http.StatusUnsupportedMediaType {
		t.Fatalf("status = %d, want 415; body=%s", w.Code, w.Body.String())
	}
}

// Only a few thumbnail jobs may run at once; a request that cannot get a slot
// is answered 503 instead of piling up.
func TestThumbnail_ConcurrentJobsAreLimited(t *testing.T) {
	env := newTestEnv(t)
	claims := createTestUser(t, env)
	root := createTestSyncRoot(t, env, claims.UserID, "thumbsem")
	seedFile(t, env, claims, root, "/pic.png", string(smallPNG(t)))

	for i := 0; i < thumbMaxConcurrent; i++ {
		thumbSlots <- struct{}{}
	}
	defer func() {
		for i := 0; i < thumbMaxConcurrent; i++ {
			<-thumbSlots
		}
	}()

	r := reqWithClaims("GET", "/sync-roots/"+root.ID.String()+"/files/thumbnail?path=/pic.png&size=64", nil, claims)
	r = withURLParams(r, "rootID", root.ID.String())
	// Short deadline: lookups finish well within it, the slot wait does not.
	ctx, cancel := context.WithTimeout(r.Context(), 500*time.Millisecond)
	defer cancel()
	r = r.WithContext(ctx)
	w := httptest.NewRecorder()
	env.handler.Thumbnail(w, r)
	if w.Code != http.StatusServiceUnavailable {
		t.Fatalf("status = %d, want 503; body=%s", w.Code, w.Body.String())
	}
}

// An embedded 3MF image goes through the same dimension limit as every other
// source.
func TestThumbnail_3MFEmbeddedImageBombIsRejected(t *testing.T) {
	env := newTestEnv(t)
	claims := createTestUser(t, env)
	root := createTestSyncRoot(t, env, claims.UserID, "thumb3mf")

	var zb bytes.Buffer
	zw := zip.NewWriter(&zb)
	fw, err := zw.Create("Metadata/thumbnail.png")
	if err != nil {
		t.Fatal(err)
	}
	_, _ = fw.Write(pngBomb())
	if err := zw.Close(); err != nil {
		t.Fatal(err)
	}
	seedFile(t, env, claims, root, "/model.3mf", zb.String())

	r := reqWithClaims("GET", "/sync-roots/"+root.ID.String()+"/files/thumbnail?path=/model.3mf&size=64", nil, claims)
	r = withURLParams(r, "rootID", root.ID.String())
	w := httptest.NewRecorder()
	env.handler.Thumbnail(w, r)
	if w.Code != http.StatusUnsupportedMediaType {
		t.Fatalf("status = %d, want 415; body=%s", w.Code, w.Body.String())
	}
}

// External-tool output is bounded: the writer fails the copy once over limit.
func TestCapWriter_RejectsOutputOverLimit(t *testing.T) {
	cw := &capWriter{max: 8}
	if _, err := cw.Write([]byte("12345678")); err != nil {
		t.Fatalf("within limit: %v", err)
	}
	if _, err := cw.Write([]byte("9")); err == nil {
		t.Fatal("write over the limit must fail")
	}
	if cw.Len() != 8 {
		t.Fatalf("buffer grew past the limit: %d", cw.Len())
	}
}
