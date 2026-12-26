package storage

import (
	"encoding/hex"
	"errors"
	"path"
	"strings"
	"unicode"
	"unicode/utf8"

	"github.com/google/uuid"
	"lukechampine.com/blake3"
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

// maxStagingStem is what a segment may keep of the target name once the
// staging marker and its UUID have their room.
const maxStagingStem = MaxSegmentBytes - len(stagingMarker) - 36

// StagingPath returns a fresh staging path next to target. Every name it
// returns fits into one path segment, however long the target's name is.
func StagingPath(target string) string {
	dir, base := path.Split(target)
	return dir + stagingStem(base) + stagingMarker + uuid.NewString()
}

// stagingStem is the part of a staging name taken from the target name. A name
// that has to be cut keeps a digest of the whole, so two long names sharing a
// prefix never share their staging files.
func stagingStem(base string) string {
	return ShortenName(base, maxStagingStem)
}

// ShortenName returns name unchanged when it has at most limit bytes, and
// otherwise a prefix cut on a rune boundary followed by a digest of the whole
// name, together no longer than limit.
func ShortenName(name string, limit int) string {
	if len(name) <= limit {
		return name
	}
	sum := blake3.Sum256([]byte(name))
	tail := "~" + hex.EncodeToString(sum[:4])
	cut := max(limit-len(tail), 0)
	for cut > 0 && !utf8.RuneStart(name[cut]) {
		cut--
	}
	return name[:cut] + tail
}

func isStagingName(seg string) bool {
	return !strings.HasPrefix(seg, tmpPrefix) && IsReservedSegment(seg)
}

// IsStagingPath reports whether p names a staging file. Each one belongs to
// exactly one rename.
func IsStagingPath(p string) bool {
	return isStagingName(path.Base(p))
}

// supersededName is the top-level name no new entry may take: trash paths of
// what lies below it would land in the storage layer's own area (supersededDir).
const supersededName = ".superseded"

// SupersededTop returns the first segment of p when it is that reserved name.
func SupersededTop(p string) (string, bool) {
	first, _, _ := strings.Cut(strings.TrimLeft(p, "/"), "/")
	return first, strings.EqualFold(first, supersededName)
}

func isTrashPath(p string) bool {
	return strings.HasPrefix(strings.TrimLeft(p, "/"), TrashDirName+"/")
}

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
