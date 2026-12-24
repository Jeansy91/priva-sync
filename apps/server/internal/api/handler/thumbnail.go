package handler

import (
	"encoding/hex"
	"image"
	"io"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"strings"

	"github.com/google/uuid"

	"privasync/server/internal/api/middleware"
	"privasync/server/internal/thumbnail"
)

// GET /api/v1/sync-roots/{rootID}/files/thumbnail?path=/foo.png&size=128
// Liefert ein quadratisches, mittig zugeschnittenes JPEG-Thumbnail.
// Cache liegt unter <data>/thumbs/<userID>/<rootID>/<hash>_<size>.jpg —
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
	if !isLiveFile(dbFile, err) {
		writeError(w, http.StatusNotFound, ErrFileNotFound, "file not found")
		return
	}

	ext := strings.ToLower(filepath.Ext(cleanPath))
	_, isImage := thumbnail.ImageExts[ext]
	_, isVideo := thumbnail.VideoExts[ext]
	_, isHEIC := thumbnail.HEICExts[ext]
	_, isComic := thumbnail.ComicExts[ext]
	isSVG := ext == ".svg"
	isPDF := ext == ".pdf"
	is3MF := ext == ".3mf"
	isMesh := ext == ".stl" || ext == ".obj" || ext == ".ply"
	if !isImage && !isVideo && !isSVG && !isPDF && !is3MF && !isMesh && !isHEIC && !isComic {
		writeError(w, http.StatusUnsupportedMediaType, ErrUnsupportedThumbFormat,
			"format not supported for thumbnails")
		return
	}

	// SVG ist Vektorformat, klein -> 1:1 ausliefern statt rasterisieren.
	if isSVG {
		w.Header().Set("Content-Type", "image/svg+xml")
		w.Header().Set("Cache-Control", "private, max-age=86400")
		if err := h.storage.ServeFile(userID, rootID.String(), cleanPath, w); err != nil {
			writeError(w, http.StatusNotFound, ErrFileNotFound, "file not found")
		}
		return
	}
	// Video braucht externes ffmpeg. Wenn nicht installiert -> 415, Client
	// fällt auf das Datei-Icon zurück.
	if isVideo {
		if _, err := exec.LookPath("ffmpeg"); err != nil {
			writeError(w, http.StatusUnsupportedMediaType, ErrUnsupportedThumbFormat,
				"video thumbnails require ffmpeg")
			return
		}
	}
	// PDF nutzt pdftoppm (poppler-utils) — fehlt das Binary, fällt der
	// Client auf das Datei-Icon zurück (gleicher Vertrag wie bei Video).
	if isPDF {
		if _, err := exec.LookPath("pdftoppm"); err != nil {
			writeError(w, http.StatusUnsupportedMediaType, ErrUnsupportedThumbFormat,
				"pdf thumbnails require pdftoppm")
			return
		}
	}
	// HEIC braucht libheif (heif-convert) — kein pure-Go-Decoder verfügbar.
	if isHEIC {
		if _, err := exec.LookPath("heif-convert"); err != nil {
			writeError(w, http.StatusUnsupportedMediaType, ErrUnsupportedThumbFormat,
				"heic thumbnails require heif-convert")
			return
		}
	}
	// CBR braucht externes bsdtar (libarchive). CBZ läuft via stdlib archive/zip.
	if isComic && ext == ".cbr" {
		if _, err := exec.LookPath("bsdtar"); err != nil {
			writeError(w, http.StatusUnsupportedMediaType, ErrUnsupportedThumbFormat,
				"cbr thumbnails require bsdtar")
			return
		}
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
	cacheDir := filepath.Join(h.storage.DataPath(), "thumbs", "v2", userID.String(), rootID.String())
	variants := []struct{ ext, mime string }{{"png", "image/png"}, {"jpg", "image/jpeg"}}
	// ETag bindet content-hash + size + fit + mime — Browser revalidieren so
	// bei jedem Parameter-Wechsel statt eine veraltete Antwort aus dem disk
	// cache zu liefern.
	etagFor := func(outExt string) string {
		return `"` + hashHex + "-" + strconv.Itoa(size) + "-" + fit + "-" + outExt + `"`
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
	if limit := thumbnail.SourceLimit(isImage, isVideo, isHEIC, isComic, isPDF, is3MF, isMesh); dbFile.Size > limit {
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

	// Source dekodieren — output-Format hängt vom dekodierten Bild ab
	// (echte Alpha-Pixel -> PNG, sonst JPEG), nicht von der Datei-Endung.
	var src image.Image
	if isVideo {
		frame, err := thumbnail.ExtractVideoFrame(h.storage, userID, rootID.String(), cleanPath)
		if err != nil {
			writeError(w, http.StatusUnsupportedMediaType, ErrUnsupportedThumbFormat,
				"video decode failed")
			return
		}
		src = frame
	} else if isPDF {
		frame, err := thumbnail.ExtractPDFFirstPage(h.storage, userID, rootID.String(), cleanPath)
		if err != nil {
			writeError(w, http.StatusUnsupportedMediaType, ErrUnsupportedThumbFormat,
				"pdf decode failed")
			return
		}
		src = frame
	} else if is3MF {
		// 3MF ist ZIP — Slicer-Projektbild bevorzugen, sonst Icon-Fallback.
		// (Mesh-Render aus 3D/3dmodel.model übersteigt das Budget hier.)
		img, err := thumbnail.ExtractZipThumb(h.storage, userID, rootID.String(), cleanPath)
		if err != nil {
			writeError(w, http.StatusUnsupportedMediaType, ErrUnsupportedThumbFormat,
				"3mf has no embedded thumbnail")
			return
		}
		src = img
	} else if isMesh {
		img, err := thumbnail.RenderMesh3D(h.storage, userID, rootID.String(), cleanPath, thumbnail.MaxSize)
		if err != nil {
			writeError(w, http.StatusUnsupportedMediaType, ErrUnsupportedThumbFormat,
				"mesh render failed")
			return
		}
		src = img
	} else if isHEIC {
		img, err := thumbnail.DecodeHEIC(h.storage, userID, rootID.String(), cleanPath)
		if err != nil {
			writeError(w, http.StatusUnsupportedMediaType, ErrUnsupportedThumbFormat,
				"heic decode failed")
			return
		}
		src = img
	} else if isComic {
		img, err := thumbnail.ExtractFirstComicImage(h.storage, userID, rootID.String(), cleanPath, ext)
		if err != nil {
			writeError(w, http.StatusUnsupportedMediaType, ErrUnsupportedThumbFormat,
				"comic extract failed")
			return
		}
		src = img
	} else {
		f, err := h.storage.Open(userID, rootID.String(), cleanPath)
		if err != nil {
			writeError(w, http.StatusNotFound, ErrFileNotFound, "file not found")
			return
		}
		decoded, err := thumbnail.DecodeImageStream(f, thumbnail.MaxImageBytes)
		_ = f.Close()
		if err != nil {
			writeError(w, http.StatusUnsupportedMediaType, ErrUnsupportedThumbFormat,
				"image decode failed")
			return
		}
		src = decoded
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
