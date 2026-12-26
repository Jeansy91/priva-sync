package handler

import (
	"errors"
	"net/http"
	"syscall"

	"privasync/server/internal/repository"
	"privasync/server/internal/storage"
)

// writeDomainError answers the errors that refuse a write for what its path is,
// and reports whether err was one. They are 422 and never 409: the desktop
// client reads a 409 as a version conflict, and takes a 422 as a refusal.
func writeDomainError(w http.ResponseWriter, err error) bool {
	switch {
	// ENOTDIR: staging next to the target already failed on the file above it.
	case errors.Is(err, repository.ErrParentNotDirectory), errors.Is(err, syscall.ENOTDIR):
		writeError(w, http.StatusUnprocessableEntity, ErrParentNotDirectory, "a parent of the path is a file")
	case errors.Is(err, repository.ErrPathIsDirectory):
		writeError(w, http.StatusUnprocessableEntity, ErrPathIsDirectory, "path is a folder")
	case errors.Is(err, storage.ErrReservedPath), errors.Is(err, storage.ErrInvalidUserPath):
		writeError(w, http.StatusBadRequest, ErrInvalidPath, "invalid path")
	default:
		return false
	}
	return true
}
