package storage

import (
	"errors"
	"strings"
	"unicode"
	"unicode/utf8"

	"github.com/google/uuid"
)

// Limits applied to every path a user can name. They bound the work
// ensureAncestors and the path index do per request and keep names within what
// common filesystems accept.
const (
	MaxPathBytes    = 4096
	MaxSegmentBytes = 255
	MaxPathDepth    = 128
)

var (
	// ErrInvalidUserPath: too long, too deep, invalid UTF-8 or control chars.
	ErrInvalidUserPath = errors.New("invalid path")
	// ErrReservedPath: the path uses a name the storage layer keeps for itself
	// (trash area, staging and temp files).
	ErrReservedPath = errors.New("reserved path name")
)

const (
	stagingMarker = ".staging-"
	tmpPrefix     = ".tmp-"
)

// IsReservedSegment reports whether a single path segment collides with a name
// the storage layer owns: ".tmp-*" temp files and "*.staging-<uuid>" staging
// files. (".trash" is only reserved as the first segment, see ValidateUserPath.)
func IsReservedSegment(seg string) bool {
	if strings.HasPrefix(seg, tmpPrefix) {
		return true
	}
	if i := strings.LastIndex(seg, stagingMarker); i >= 0 {
		rest := seg[i+len(stagingMarker):]
		if len(rest) == 36 {
			if _, err := uuid.Parse(rest); err == nil {
				return true
			}
		}
	}
	return false
}

// ValidateUserPath checks a slash-separated user path (leading slash optional)
// against the length/depth limits and the reserved names. It returns
// ErrInvalidUserPath or ErrReservedPath (wrapped is not needed; compare with
// errors.Is). Every entry point that accepts a user-chosen path calls this.
func ValidateUserPath(p string) error {
	if len(p) > MaxPathBytes || !utf8.ValidString(p) {
		return ErrInvalidUserPath
	}
	for _, r := range p {
		if unicode.IsControl(r) {
			return ErrInvalidUserPath
		}
	}
	depth := 0
	for _, seg := range strings.Split(p, "/") {
		if seg == "" {
			continue
		}
		depth++
		if depth > MaxPathDepth || len(seg) > MaxSegmentBytes {
			return ErrInvalidUserPath
		}
		if depth == 1 && strings.EqualFold(seg, TrashDirName) {
			return ErrReservedPath
		}
		if IsReservedSegment(seg) {
			return ErrReservedPath
		}
	}
	return nil
}
