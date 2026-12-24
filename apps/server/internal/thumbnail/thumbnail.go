// Package thumbnail turns stored files into preview images: format detection,
// source and resource limits, decoding and scaling. Authorisation, caching and
// the HTTP response belong to the caller.
package thumbnail

import (
	"bytes"
	"context"
	"errors"
	"image"
	_ "image/gif"
	"image/jpeg"
	"image/png"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"time"

	"github.com/google/uuid"
	"golang.org/x/image/draw"
	_ "golang.org/x/image/tiff"
	_ "golang.org/x/image/webp"
)

const (
	DefaultSize  = 256
	MaxSize      = 512
	thumbQuality = 82

	// thumbMaxPixels caps the declared pixel count of a source image before
	// it is decoded; thumbExecTimeout bounds every external converter.
	thumbMaxPixels   = 50_000_000
	thumbExecTimeout = 30 * time.Second

	// thumbMaxEntryBytes caps a single archive entry read into memory.
	thumbMaxEntryBytes = 100 << 20

	// Source-size caps per format, checked against the booked file size before
	// any byte is read. Plain images and meshes are decoded in memory, the rest
	// goes through a temp copy and an external tool.
	MaxImageBytes      = 100 << 20
	thumbMaxHEICBytes  = 100 << 20
	thumbMaxPDFBytes   = 200 << 20
	thumbMaxComicBytes = 512 << 20
	thumbMax3MFBytes   = 256 << 20
	thumbMaxMeshBytes  = 100 << 20
	thumbMaxVideoBytes = 2 << 30

	// thumbMaxToolOutput caps what an external converter may write to
	// stdout/stderr that we keep in memory; thumbMaxListing caps a `bsdtar -tf`
	// listing.
	thumbMaxToolOutput = thumbMaxEntryBytes
	thumbMaxListing    = 4 << 20
	thumbMaxStderr     = 64 << 10

	// MaxConcurrent bounds thumbnail jobs that decode or render at once,
	// server-wide; thumbQueueWait is how long a request waits for a slot.
	MaxConcurrent  = 4
	thumbQueueWait = 15 * time.Second
)

// thumbSlots is the global semaphore for thumbnail rendering.
var thumbSlots = make(chan struct{}, MaxConcurrent)

// AcquireSlot waits for a rendering slot; false means the caller gave up
// (context done) or the queue wait elapsed.
func AcquireSlot(ctx context.Context) bool {
	select {
	case thumbSlots <- struct{}{}:
		return true
	default:
	}
	t := time.NewTimer(thumbQueueWait)
	defer t.Stop()
	select {
	case thumbSlots <- struct{}{}:
		return true
	case <-ctx.Done():
		return false
	case <-t.C:
		return false
	}
}

func ReleaseSlot() { <-thumbSlots }

// errOutputTooLarge is returned by capWriter once its limit is exceeded.
var errOutputTooLarge = errors.New("tool output exceeds limit")

// capWriter buffers up to max bytes and fails the write beyond that, which
// makes exec abort the copy and report an error instead of growing without
// bound.
type capWriter struct {
	buf bytes.Buffer
	max int
}

func (c *capWriter) Write(p []byte) (int, error) {
	if c.buf.Len()+len(p) > c.max {
		return 0, errOutputTooLarge
	}
	return c.buf.Write(p)
}

func (c *capWriter) Bytes() []byte  { return c.buf.Bytes() }
func (c *capWriter) String() string { return c.buf.String() }
func (c *capWriter) Len() int       { return c.buf.Len() }
func (c *capWriter) Reset()         { c.buf.Reset() }

// SourceLimit returns the largest source (by booked size) the given
// format may have, or 0 for formats that are not rendered from bytes.
func SourceLimit(isImage, isVideo, isHEIC, isComic, isPDF, is3MF, isMesh bool) int64 {
	switch {
	case isImage:
		return MaxImageBytes
	case isHEIC:
		return thumbMaxHEICBytes
	case isPDF:
		return thumbMaxPDFBytes
	case isComic:
		return thumbMaxComicBytes
	case is3MF:
		return thumbMax3MFBytes
	case isMesh:
		return thumbMaxMeshBytes
	case isVideo:
		return thumbMaxVideoBytes
	}
	return 0
}

// DecodeImageStream decodes an image from r without buffering the whole file:
// DecodeConfig sees at most limit bytes (some decoders slurp their reader), the
// dimensions are checked, and only then is the image decoded from a rewound,
// equally limited reader.
func DecodeImageStream(f io.ReadSeeker, limit int64) (image.Image, error) {
	cfg, _, err := image.DecodeConfig(io.LimitReader(f, limit))
	if err != nil {
		return nil, err
	}
	if cfg.Width <= 0 || cfg.Height <= 0 || int64(cfg.Width)*int64(cfg.Height) > thumbMaxPixels {
		return nil, errors.New("image dimensions exceed limit")
	}
	if _, err := f.Seek(0, io.SeekStart); err != nil {
		return nil, err
	}
	img, _, err := image.Decode(io.LimitReader(f, limit))
	return img, err
}

// decodeImageLimited decodes data only if its declared dimensions are within
// thumbMaxPixels.
func decodeImageLimited(data []byte) (image.Image, error) {
	cfg, _, err := image.DecodeConfig(bytes.NewReader(data))
	if err != nil {
		return nil, err
	}
	if cfg.Width <= 0 || cfg.Height <= 0 || int64(cfg.Width)*int64(cfg.Height) > thumbMaxPixels {
		return nil, errors.New("image dimensions exceed limit")
	}
	img, _, err := image.Decode(bytes.NewReader(data))
	return img, err
}

var ImageExts = map[string]struct{}{
	".jpg": {}, ".jpeg": {}, ".png": {}, ".gif": {},
	".tif": {}, ".tiff": {}, ".webp": {},
}

// HEICExts brauchen einen externen Decoder (libheif) — landen nicht in
// ImageExts, weil image.Decode sie nicht öffnet.
var HEICExts = map[string]struct{}{
	".heic": {}, ".heif": {},
}

var ComicExts = map[string]struct{}{
	".cbz": {}, ".cbr": {},
}

var VideoExts = map[string]struct{}{
	".mp4": {}, ".webm": {}, ".mov": {}, ".m4v": {}, ".ogv": {},
}

// HasTransparency scannt alle Pixel. Bei einem 256er-Thumb sind das
// 65k Lookups — < 1 ms. Stichproben verfehlen Transparenz, die nicht an den
// Ecken liegt (z.B. Logos mit opaken Rändern und transparentem Innenraum).
func HasTransparency(img image.Image) bool {
	b := img.Bounds()
	for y := b.Min.Y; y < b.Max.Y; y++ {
		for x := b.Min.X; x < b.Max.X; x++ {
			_, _, _, a := img.At(x, y).RGBA()
			if a < 0xFFFF {
				return true
			}
		}
	}
	return false
}

// ExtractVideoFrame ruft ffmpeg, um einen Frame des Videos als PNG zu lesen.
// ffmpeg liest aus einer Temp-Datei (Streaming-Decode aus stdin scheitert
// häufig an mp4 mit hinten liegender moov-Atom) und schreibt das PNG auf
// stdout, das wir direkt decodieren.
func ExtractVideoFrame(s Source, userID uuid.UUID, rootID, filePath string) (image.Image, error) {
	bin, err := exec.LookPath("ffmpeg")
	if err != nil {
		return nil, err
	}
	tmp, err := os.CreateTemp("", "priva-thumb-*.bin")
	if err != nil {
		return nil, err
	}
	defer os.Remove(tmp.Name())
	if err := s.ServeFile(userID, rootID, filePath, tmp); err != nil {
		_ = tmp.Close()
		return nil, err
	}
	_ = tmp.Close()

	ctx, cancel := context.WithTimeout(context.Background(), thumbExecTimeout)
	defer cancel()
	cmd := exec.CommandContext(ctx, bin,
		"-loglevel", "error",
		"-ss", "00:00:00.5",
		"-i", tmp.Name(),
		"-frames:v", "1",
		"-f", "image2pipe",
		"-vcodec", "png",
		"-",
	)
	out := &capWriter{max: thumbMaxToolOutput}
	stderr := &capWriter{max: thumbMaxStderr}
	cmd.Stdout = out
	cmd.Stderr = stderr
	// A video shorter than 0.5s yields no frame at the seek point; depending
	// on the ffmpeg version that is either a non-zero exit or exit 0 with
	// empty output. Both cases retry from the start.
	if err := cmd.Run(); err != nil || out.Len() == 0 {
		cmd2 := exec.CommandContext(ctx, bin,
			"-loglevel", "error",
			"-i", tmp.Name(),
			"-frames:v", "1",
			"-f", "image2pipe",
			"-vcodec", "png",
			"-",
		)
		out.Reset()
		cmd2.Stdout = out
		cmd2.Stderr = stderr
		if err := cmd2.Run(); err != nil {
			return nil, errors.New("ffmpeg: " + stderr.String())
		}
	}
	return decodeImageLimited(out.Bytes())
}

// ExtractPDFFirstPage rendert die erste Seite eines PDF via pdftoppm
// (poppler-utils). Schreibt die Quelle in eine Temp-Datei und liest das
// erzeugte JPEG zurück. Fehlt pdftoppm, wird der Aufruf vorher abgefangen.
func ExtractPDFFirstPage(s Source, userID uuid.UUID, rootID, filePath string) (image.Image, error) {
	bin, err := exec.LookPath("pdftoppm")
	if err != nil {
		return nil, err
	}
	srcTmp, err := os.CreateTemp("", "priva-pdf-*.pdf")
	if err != nil {
		return nil, err
	}
	defer os.Remove(srcTmp.Name())
	if err := s.ServeFile(userID, rootID, filePath, srcTmp); err != nil {
		_ = srcTmp.Close()
		return nil, err
	}
	_ = srcTmp.Close()

	outRoot, err := os.MkdirTemp("", "priva-pdf-out-*")
	if err != nil {
		return nil, err
	}
	defer os.RemoveAll(outRoot)
	outPrefix := filepath.Join(outRoot, "p")

	ctx, cancel := context.WithTimeout(context.Background(), thumbExecTimeout)
	defer cancel()
	cmd := exec.CommandContext(ctx, bin,
		"-jpeg",
		"-singlefile",
		"-r", "96",
		"-f", "1", "-l", "1",
		srcTmp.Name(),
		outPrefix,
	)
	stderr := &capWriter{max: thumbMaxStderr}
	cmd.Stderr = stderr
	if err := cmd.Run(); err != nil {
		return nil, errors.New("pdftoppm: " + stderr.String())
	}
	data, err := readFileCapped(outPrefix+".jpg", thumbMaxToolOutput)
	if err != nil {
		return nil, err
	}
	return decodeImageLimited(data)
}

// readFileCapped reads a converter's output file, refusing anything above max.
func readFileCapped(name string, max int64) ([]byte, error) {
	f, err := os.Open(name)
	if err != nil {
		return nil, err
	}
	defer f.Close()
	data, err := io.ReadAll(io.LimitReader(f, max+1))
	if err != nil {
		return nil, err
	}
	if int64(len(data)) > max {
		return nil, errOutputTooLarge
	}
	return data, nil
}

// Source streams the bytes of a stored file.
type Source interface {
	ServeFile(userID uuid.UUID, rootID, filePath string, w io.Writer) error
}

func Encode(w io.Writer, img image.Image, useAlpha bool) error {
	if useAlpha {
		return png.Encode(w, img)
	}
	return jpeg.Encode(w, img, &jpeg.Options{Quality: thumbQuality})
}

// Contain skaliert das Bild aspect-ratio-erhaltend so, dass die
// längere Seite genau `size` Pixel misst. Es wird kein Hintergrund hinzugefügt
// und nicht gecroppt — der Caller erhält ein rechteckiges Bild und kann es
// in seiner Layout-Box per CSS positionieren.
func Contain(src image.Image, size int) image.Image {
	b := src.Bounds()
	srcW, srcH := b.Dx(), b.Dy()
	if srcW <= 0 || srcH <= 0 {
		return src
	}
	dstW, dstH := size, size
	if srcW >= srcH {
		dstH = int(float64(size) * float64(srcH) / float64(srcW))
		if dstH < 1 {
			dstH = 1
		}
	} else {
		dstW = int(float64(size) * float64(srcW) / float64(srcH))
		if dstW < 1 {
			dstW = 1
		}
	}
	dst := image.NewNRGBA(image.Rect(0, 0, dstW, dstH))
	draw.BiLinear.Scale(dst, dst.Bounds(), src, b, draw.Src, nil)
	return dst
}

// Square croppt das Bild mittig auf ein Quadrat und skaliert es per
// BiLinear auf size x size. Schnell genug für On-Demand-Generierung und gut
// genug für Thumbnails — vermeidet eine schwere Resize-Lib.
func Square(src image.Image, size int) image.Image {
	b := src.Bounds()
	side := b.Dx()
	if b.Dy() < side {
		side = b.Dy()
	}
	x0 := b.Min.X + (b.Dx()-side)/2
	y0 := b.Min.Y + (b.Dy()-side)/2
	cropRect := image.Rect(x0, y0, x0+side, y0+side)

	// NRGBA (non-premultiplied) + draw.Src statt RGBA+Over — erhält die
	// originalen RGB-Werte unter alpha=0, sodass Encoder/Browser den
	// Hintergrund nicht als Schwarz fehlinterpretieren.
	dst := image.NewNRGBA(image.Rect(0, 0, size, size))
	draw.BiLinear.Scale(dst, dst.Bounds(), src, cropRect, draw.Src, nil)
	return dst
}
