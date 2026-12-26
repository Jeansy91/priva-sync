package handler

import (
	"encoding/hex"
	"errors"
	"image"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"strconv"
	"strings"

	"github.com/google/uuid"

	"privasync/server/internal/api/middleware"
	"privasync/server/internal/delivery"
	"privasync/server/internal/thumbnail"
)

// GET /api/v1/sync-roots/{rootID}/files/thumbnail?path=/foo.png&size=128
// Liefert ein quadratisches, mittig zugeschnittenes JPEG-Thumbnail.
// Cache liegt unter <data>/thumbs/<version>/<userID>/<rootID>/<hash>_<size>_<fit>.<ext> —
// pro Content-Hash, sodass identische Inhalte denselben Thumb teilen.
func (h *FileHandler) Thumbnail(w http.ResponseWriter, r *http.Request) {
	claims := middleware.ClaimsFromContext(r.Context())
	root, ok := requireSyncRoot(w, r, h.syncRoots)
	if !ok {
		return
	}
	h.serveThumbnail(w, r, claims.UserID, root.ID, r.URL.Query().Get("path"))
}

// GET /api/v1/shared-mounts/{shareID}/thumbnail?path=/foo.png&size=128
// Recipient-side analogue of Thumbnail. Resolves the share, validates that
// the caller is the target, then renders the thumb using the giver's
// storage scope so the cache is shared across both surfaces.
func (h *FileHandler) MountThumbnail(w http.ResponseWriter, r *http.Request) {
	share := requireMount(w, r, h.shares)
	if share == nil {
		return
	}
	target, ok := mountSubPath(w, r, share, false)
	if !ok {
		return
	}
	h.serveThumbnail(w, r, share.UserID, *share.SyncRootID, target)
}

func (h *FileHandler) serveThumbnail(w http.ResponseWriter, r *http.Request, userID uuid.UUID, rootID uuid.UUID, filePath string) {
	cleanPath, err := sanitizePath(filePath)
	if err != nil {
		writeError(w, http.StatusBadRequest, ErrInvalidPath, "invalid path")
		return
	}

	dbFile, err := h.files.FindByPath(r.Context(), rootID, cleanPath)
	if !requireLiveFile(w, dbFile, err) {
		return
	}

	ext := strings.ToLower(filepath.Ext(cleanPath))
	isSVG := ext == ".svg"
	format, renderable := thumbnail.Lookup(ext)
	if !isSVG && !renderable {
		writeError(w, http.StatusUnsupportedMediaType, ErrUnsupportedThumbFormat,
			"format not supported for thumbnails")
		return
	}

	// SVG ist Vektorformat, klein -> 1:1 ausliefern statt rasterisieren.
	if isSVG {
		f, err := delivery.Open(r.Context(), h.files, h.storage, userID, rootID, cleanPath, dbFile)
		if err != nil {
			writeDeliveryError(w, cleanPath, err)
			return
		}
		defer func() { _ = f.Close() }()
		w.Header().Set("Content-Type", "image/svg+xml")
		w.Header().Set("Cache-Control", "private, max-age=86400")
		_, _ = io.Copy(w, f)
		return
	}
	if !format.Available() {
		writeError(w, http.StatusUnsupportedMediaType, ErrUnsupportedThumbFormat, format.MissingTool)
		return
	}

	size := thumbnail.DefaultSize
	if s := r.URL.Query().Get("size"); s != "" {
		if n, err := strconv.Atoi(s); err == nil && n > 0 {
			if n > thumbnail.MaxSize {
				n = thumbnail.MaxSize
			}
			size = n
		}
	}
	// fit=contain skaliert ohne Crop und behält die Original-Aspect-Ratio —
	// die UI-Vorschau soll das Bild nicht zentriert beschneiden.
	fit := "square"
	if f := strings.ToLower(r.URL.Query().Get("fit")); f == "contain" {
		fit = "contain"
	}

	// The output format (PNG with alpha, JPEG otherwise) depends on the decoded
	// pixels, so the cache and the ETag are probed for both variants -- before
	// any decoding or rendering happens.
	hashHex := hex.EncodeToString(dbFile.ContentHash)
	cacheDir := filepath.Join(h.storage.DataPath(), "thumbs", thumbnail.CacheVersion, userID.String(), rootID.String())
	variants := []struct{ ext, mime string }{{"png", "image/png"}, {"jpg", "image/jpeg"}}
	// ETag bindet content-hash + size + fit + mime — Browser revalidieren so
	// bei jedem Parameter-Wechsel statt eine veraltete Antwort aus dem disk
	// cache zu liefern.
	etagFor := func(outExt string) string {
		return `"` + thumbnail.CacheVersion + "-" + hashHex + "-" + strconv.Itoa(size) + "-" + fit + "-" + outExt + `"`
	}
	if inm := r.Header.Get("If-None-Match"); inm != "" {
		for _, v := range variants {
			if inm == etagFor(v.ext) {
				w.Header().Set("ETag", inm)
				w.Header().Set("Cache-Control", "private, max-age=0, must-revalidate")
				w.WriteHeader(http.StatusNotModified)
				return
			}
		}
	}
	// cachePath/cacheDir are built only from hex(content-hash), the caller's
	// uuid, an int size and a whitelisted fit/ext — no user-supplied path
	// segment reaches them, so the G703 taint below is a false positive.
	for _, v := range variants {
		cachePath := filepath.Join(cacheDir, hashHex+"_"+strconv.Itoa(size)+"_"+fit+"."+v.ext)
		f, err := os.Open(cachePath) //#nosec G703
		if err != nil {
			continue
		}
		var hdr [8]byte
		n, _ := f.Read(hdr[:])
		if matchesMagic(v.mime, hdr[:n]) {
			if _, err := f.Seek(0, io.SeekStart); err == nil {
				w.Header().Set("Content-Type", v.mime)
				w.Header().Set("ETag", etagFor(v.ext))
				w.Header().Set("Cache-Control", "private, max-age=0, must-revalidate")
				_, _ = io.Copy(w, f)
				_ = f.Close()
				return
			}
		}
		_ = f.Close()
		_ = os.Remove(cachePath) //#nosec G703 -- see cachePath note above
	}

	// Cache miss: bound the source by its booked size, then take a rendering
	// slot so only a few decodes/renders run at once.
	if dbFile.Size > format.MaxSourceBytes {
		writeError(w, http.StatusUnsupportedMediaType, ErrUnsupportedThumbFormat,
			"source too large for a thumbnail")
		return
	}
	if !thumbnail.AcquireSlot(r.Context()) {
		w.Header().Set("Retry-After", "5")
		writeError(w, http.StatusServiceUnavailable, ErrInternal, "thumbnail renderer busy")
		return
	}
	defer thumbnail.ReleaseSlot()

	// The renderer reads the verified handle, so nothing else can end up in the
	// cache under this content hash.
	source, err := delivery.Open(r.Context(), h.files, h.storage, userID, rootID, cleanPath, dbFile)
	if err != nil {
		writeDeliveryError(w, cleanPath, err)
		return
	}
	defer func() { _ = source.Close() }()

	// Source dekodieren — output-Format hängt vom dekodierten Bild ab
	// (echte Alpha-Pixel -> PNG, sonst JPEG), nicht von der Datei-Endung.
	src, err := format.Render(openedSource{source}, userID, rootID.String(), cleanPath)
	if errors.Is(err, thumbnail.ErrSourceUnavailable) {
		writeError(w, http.StatusNotFound, ErrFileNotFound, "file not found")
		return
	}
	if err != nil {
		writeError(w, http.StatusUnsupportedMediaType, ErrUnsupportedThumbFormat, format.Failure)
		return
	}

	var thumb image.Image
	if fit == "contain" {
		thumb = thumbnail.Contain(src, size)
	} else {
		thumb = thumbnail.Square(src, size)
	}
	useAlpha := thumbnail.HasTransparency(thumb)
	outExt := "jpg"
	outMime := "image/jpeg"
	if useAlpha {
		outExt = "png"
		outMime = "image/png"
	}

	cachePath := filepath.Join(cacheDir, hashHex+"_"+strconv.Itoa(size)+"_"+fit+"."+outExt)
	w.Header().Set("Content-Type", outMime)
	w.Header().Set("ETag", etagFor(outExt))
	w.Header().Set("Cache-Control", "private, max-age=0, must-revalidate")

	if err := os.MkdirAll(cacheDir, 0o755); err == nil { //#nosec G703 -- see cachePath note above
		if cf, err := os.Create(cachePath); err == nil { //#nosec G703 -- see cachePath note above
			_ = thumbnail.Encode(cf, thumb, useAlpha)
			_ = cf.Close()
		}
	}

	_ = thumbnail.Encode(w, thumb, useAlpha)
}

// openedSource hands a renderer an already opened file instead of letting it
// resolve the path again.
type openedSource struct{ f *os.File }

func (s openedSource) Open(uuid.UUID, string, string) (*os.File, error) {
	_, err := s.f.Seek(0, io.SeekStart)
	return s.f, err
}

func (s openedSource) ServeFile(_ uuid.UUID, _, _ string, w io.Writer) error {
	if _, err := s.f.Seek(0, io.SeekStart); err != nil {
		return err
	}
	_, err := io.Copy(w, s.f)
	return err
}

func matchesMagic(mime string, hdr []byte) bool {
	switch mime {
	case "image/png":
		return len(hdr) >= 8 &&
			hdr[0] == 0x89 && hdr[1] == 0x50 && hdr[2] == 0x4E && hdr[3] == 0x47 &&
			hdr[4] == 0x0D && hdr[5] == 0x0A && hdr[6] == 0x1A && hdr[7] == 0x0A
	case "image/jpeg":
		return len(hdr) >= 3 && hdr[0] == 0xFF && hdr[1] == 0xD8 && hdr[2] == 0xFF
	}
	return false
}
