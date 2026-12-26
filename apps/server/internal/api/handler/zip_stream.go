package handler

import (
	"archive/zip"
	"context"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"net/http"

	"github.com/google/uuid"

	"privasync/server/internal/delivery"
	"privasync/server/internal/model"
	"privasync/server/internal/storage"
)

// zipStream builds a ZIP download file by file. The headers go out with the
// first entry, so until then a failure still gets a status of its own.
type zipStream struct {
	w               http.ResponseWriter
	name            string
	idx             delivery.Index
	stor            *storage.Service
	ownerID, rootID uuid.UUID

	zw      *zip.Writer
	flusher http.Flusher
}

func (z *zipStream) start() {
	if z.zw == nil {
		z.zw, z.flusher = startZipResponse(z.w, z.name)
	}
}

// add appends row under entryName. An entry only ever holds the content of its
// row; when that is not ready the error ends the whole archive (ADR-0104).
func (z *zipStream) add(ctx context.Context, entryName string, row model.File) error {
	f, err := delivery.Open(ctx, z.idx, z.stor, z.ownerID, z.rootID, row.Path, &row)
	if err != nil {
		return fmt.Errorf("opening %s: %w", row.Path, err)
	}
	defer func() { _ = f.Close() }()

	z.start()
	entry, err := z.zw.CreateHeader(&zip.FileHeader{
		Name:     entryName,
		Method:   zip.Deflate,
		Modified: row.MTime,
	})
	if err != nil {
		return fmt.Errorf("zip header for %s: %w", row.Path, err)
	}
	if _, err := io.Copy(entry, f); err != nil {
		return fmt.Errorf("serving %s: %w", row.Path, err)
	}
	// Push the in-flight buffer after each file so the browser can stream
	// into the save dialog rather than wait for the whole ZIP.
	if z.flusher != nil {
		_ = z.zw.Flush()
		z.flusher.Flush()
	}
	return nil
}

// finish closes the archive after the walk that filled it returned err. Once
// bytes are out, a failure cuts the connection without closing the archive: a
// finished ZIP that silently lacks files would look like a complete download.
func (z *zipStream) finish(err error) {
	switch {
	case err == nil:
		if z.zw != nil {
			_ = z.zw.Close()
		}
	case z.zw != nil:
		slog.Warn("zip: stream aborted mid-archive", "root_id", z.rootID, "error", err)
		panic(http.ErrAbortHandler)
	case errors.Is(err, delivery.ErrNotReady):
		writeError(z.w, http.StatusNotFound, ErrFileNotFound, "file not found")
	default:
		slog.Error("zip: walk failed", "root_id", z.rootID, "error", err)
		writeError(z.w, http.StatusInternalServerError, ErrInternal, "internal error")
	}
}
