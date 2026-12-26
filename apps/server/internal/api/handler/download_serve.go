package handler

import (
	"net/http"
	"path"

	"github.com/google/uuid"

	"privasync/server/internal/model"
	"privasync/server/internal/storage"
)

// serveFileContent answers a download over a seekable handle rather than
// copying the whole file into the response. That is what buys Range support:
// http.ServeContent turns a range request into a 206 covering only the
// requested window, so a client fetching a few kilobytes of a multi-GB file no
// longer pulls the entire file across the wire (ADR-0047).
//
// Bytes of another size than the row says are not the file the row describes:
// its rename still waits in the outbox, and what sits at the path until then is
// an earlier or a moved-away file. That answers 404 like a path not there yet.
//
// Callers set their own identity headers (X-Content-Hash, X-Server-Version)
// beforehand; those describe the whole file and stay on a partial response.
func serveFileContent(
	w http.ResponseWriter,
	r *http.Request,
	store *storage.Service,
	ownerID uuid.UUID,
	rootID, filePath string,
	row *model.File,
) {
	f, err := store.Open(ownerID, rootID, filePath)
	if err != nil {
		writeError(w, http.StatusNotFound, ErrFileNotFound, "file not found")
		return
	}
	defer f.Close()

	if info, err := f.Stat(); err != nil || info.Size() != row.Size {
		// The headers describe a file that is not the one at hand.
		w.Header().Del("X-Content-Hash")
		w.Header().Del("X-Server-Version")
		w.Header().Del("Content-Disposition")
		writeError(w, http.StatusNotFound, ErrFileNotFound, "file not found")
		return
	}

	http.ServeContent(w, r, path.Base(filePath), row.MTime, f)
}
