package thumbnail

import (
	"errors"
	"image"
	"os/exec"

	"github.com/google/uuid"
)

// ErrSourceUnavailable reports that the stored file could not be opened, as
// opposed to opened but not decodable.
var ErrSourceUnavailable = errors.New("thumbnail source unavailable")

type renderFunc func(s Source, userID uuid.UUID, rootID, filePath string) (image.Image, error)

// Format describes how the files of one extension are turned into a preview.
type Format struct {
	// tool is the external converter the renderer needs, "" for none.
	tool string
	// MissingTool is the client-facing message when tool is not installed.
	MissingTool string
	// MaxSourceBytes is the largest source, by booked size, that is rendered.
	MaxSourceBytes int64
	// Failure is the client-facing message when Render fails.
	Failure string
	Render  renderFunc
}

// Available reports whether the converter the format needs is installed.
func (f Format) Available() bool {
	if f.tool == "" {
		return true
	}
	_, err := exec.LookPath(f.tool)
	return err == nil
}

var (
	imageFormat = Format{
		MaxSourceBytes: thumbMaxImageBytes,
		Failure:        "image decode failed",
		Render:         renderImage,
	}
	// A missing converter makes the client fall back to the file icon.
	videoFormat = Format{
		tool:           "ffmpeg",
		MissingTool:    "video thumbnails require ffmpeg",
		MaxSourceBytes: thumbMaxVideoBytes,
		Failure:        "video decode failed",
		Render:         extractVideoFrame,
	}
	pdfFormat = Format{
		tool:           "pdftoppm",
		MissingTool:    "pdf thumbnails require pdftoppm",
		MaxSourceBytes: thumbMaxPDFBytes,
		Failure:        "pdf decode failed",
		Render:         extractPDFFirstPage,
	}
	// There is no pure-Go HEIC decoder.
	heicFormat = Format{
		tool:           "heif-convert",
		MissingTool:    "heic thumbnails require heif-convert",
		MaxSourceBytes: thumbMaxHEICBytes,
		Failure:        "heic decode failed",
		Render:         decodeHEIC,
	}
	// 3MF is a ZIP: the slicer's embedded project picture is used, rendering
	// the mesh inside is out of budget.
	threeMFFormat = Format{
		MaxSourceBytes: thumbMax3MFBytes,
		Failure:        "3mf has no embedded thumbnail",
		Render:         extractZipThumb,
	}
	meshFormat = Format{
		MaxSourceBytes: thumbMaxMeshBytes,
		Failure:        "mesh render failed",
		Render: func(s Source, userID uuid.UUID, rootID, filePath string) (image.Image, error) {
			return renderMesh3D(s, userID, rootID, filePath, MaxSize)
		},
	}
	cbzFormat = Format{
		MaxSourceBytes: thumbMaxComicBytes,
		Failure:        "comic extract failed",
		Render:         comicRenderer(".cbz"),
	}
	// CBZ is read by archive/zip, CBR needs libarchive.
	cbrFormat = Format{
		tool:           "bsdtar",
		MissingTool:    "cbr thumbnails require bsdtar",
		MaxSourceBytes: thumbMaxComicBytes,
		Failure:        "comic extract failed",
		Render:         comicRenderer(".cbr"),
	}
)

// formats maps a lower-case extension to its format. SVG is absent: it is a
// small vector format the caller serves verbatim.
var formats = map[string]Format{
	".jpg": imageFormat, ".jpeg": imageFormat, ".png": imageFormat, ".gif": imageFormat,
	".tif": imageFormat, ".tiff": imageFormat, ".webp": imageFormat,
	".mp4": videoFormat, ".webm": videoFormat, ".mov": videoFormat, ".m4v": videoFormat, ".ogv": videoFormat,
	".heic": heicFormat, ".heif": heicFormat,
	".cbz": cbzFormat, ".cbr": cbrFormat,
	".pdf": pdfFormat,
	".3mf": threeMFFormat,
	".stl": meshFormat, ".obj": meshFormat, ".ply": meshFormat,
}

// Lookup returns the format of a lower-case extension including the dot.
func Lookup(ext string) (Format, bool) {
	f, ok := formats[ext]
	return f, ok
}

func renderImage(s Source, userID uuid.UUID, rootID, filePath string) (image.Image, error) {
	f, err := s.Open(userID, rootID, filePath)
	if err != nil {
		return nil, ErrSourceUnavailable
	}
	defer f.Close()
	return decodeImageStream(f, thumbMaxImageBytes)
}

func comicRenderer(ext string) renderFunc {
	return func(s Source, userID uuid.UUID, rootID, filePath string) (image.Image, error) {
		return extractFirstComicImage(s, userID, rootID, filePath, ext)
	}
}
