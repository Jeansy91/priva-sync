package handler

import (
	"errors"
	"log/slog"
	"net/http"
	"path"

	"github.com/google/uuid"

	"privasync/server/internal/delivery"
	"privasync/server/internal/model"
	"privasync/server/internal/storage"
)

// serveFileContent answers a download over a seekable handle rather than
// copying the whole file into the response. That is what buys Range support:
// http.ServeContent turns a range request into a 206 covering only the
// requested window, so a client fetching a few kilobytes of a multi-GB file no
// longer pulls the entire file across the wire (ADR-0047).
//
// Callers set their own identity headers (X-Content-Hash, X-Server-Version)
// beforehand; those describe the whole file and stay on a partial response.
func serveFileContent(
	w http.ResponseWriter,
	r *http.Request,
	idx delivery.Index,
	store *storage.Service,
	ownerID, rootID uuid.UUID,
	filePath string,
	row *model.File,
) {
	f, err := delivery.Open(r.Context(), idx, store, ownerID, rootID, filePath, row)
	if err != nil {
		writeDeliveryError(w, filePath, err)
		return
	}
	defer f.Close()

	http.ServeContent(w, r, path.Base(filePath), row.MTime, f)
}

// writeDeliveryError answers a failed delivery.Open. Content that is not ready
// is a 404 like a path that is not there; the shipped clients retry it.
func writeDeliveryError(w http.ResponseWriter, filePath string, err error) {
	// The headers describe a file that is not handed out.
	w.Header().Del("X-Content-Hash")
	w.Header().Del("X-Server-Version")
	w.Header().Del("Content-Disposition")
	if errors.Is(err, delivery.ErrNotReady) {
		writeError(w, http.StatusNotFound, ErrFileNotFound, "file not found")
		return
	}
	slog.Error("delivery failed", "path", filePath, "error", err)
	writeError(w, http.StatusInternalServerError, ErrInternal, "internal error")
}
