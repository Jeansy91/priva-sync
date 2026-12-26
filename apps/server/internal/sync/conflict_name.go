package sync

import (
	"path"
	"regexp"
	"strings"

	"privasync/server/internal/storage"
)

var conflictCopySuffix = regexp.MustCompile(`^\.conflict-\d{8}T\d{6}$`)

// IsConflictCopyOf reports whether candidate is named like a conflict copy that
// buildConflictPath made next to orig.
func IsConflictCopyOf(candidate, orig string) bool {
	dir, name := path.Split(candidate)
	origDir, origName := path.Split(orig)
	if dir != origDir {
		return false
	}
	ext := path.Ext(origName)
	if len(ext) > storage.MaxSegmentBytes/2 {
		ext = ""
	}
	const markerLen = len(".conflict-20060102T150405")
	rest, ok := strings.CutSuffix(name, ext)
	if !ok || len(rest) < markerLen {
		return false
	}
	stem := storage.ShortenName(strings.TrimSuffix(origName, ext), storage.MaxSegmentBytes-markerLen-len(ext))
	return rest[:len(rest)-markerLen] == stem && conflictCopySuffix.MatchString(rest[len(rest)-markerLen:])
}
