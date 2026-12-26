package storage

import (
	"errors"
	"io/fs"
	"os"
	"path"
	"path/filepath"
	"time"

	"github.com/google/uuid"
)

// PurgeSuperseded removes the files that were set aside before cutoff and
// reports how many. A set-aside file sits alone in a directory named by a UUID,
// whose mtime is the time it arrived. Anything else in that area is left alone:
// trash of an old ".superseded" user folder has timestamp directories there and
// still belongs to its rows.
func (s *Service) PurgeSuperseded(cutoff time.Time) (int, error) {
	dirs, err := filepath.Glob(filepath.Join(s.dataPath, "*", "*", filepath.FromSlash(supersededDir)))
	if err != nil {
		return 0, err
	}
	removed := 0
	var errs []error
	for _, dir := range dirs {
		n, err := purgeSupersededDir(dir, cutoff)
		removed += n
		if err != nil {
			errs = append(errs, err)
		}
	}
	return removed, errors.Join(errs...)
}

func purgeSupersededDir(dir string, cutoff time.Time) (int, error) {
	// A link in place of the area is not followed.
	if info, err := os.Lstat(dir); err != nil || !info.IsDir() {
		return 0, nil
	}
	root, err := os.OpenRoot(dir)
	if err != nil {
		return 0, err
	}
	defer func() { _ = root.Close() }()

	var expired []string
	err = fs.WalkDir(root.FS(), ".", func(p string, d fs.DirEntry, err error) error {
		if err != nil || d.IsDir() {
			return err
		}
		parent := path.Dir(p)
		if _, err := uuid.Parse(path.Base(parent)); err != nil {
			return nil
		}
		info, err := root.Lstat(parent)
		if err != nil {
			return err
		}
		if info.ModTime().Before(cutoff) {
			expired = append(expired, p)
		}
		return nil
	})
	if err != nil {
		return 0, err
	}
	for i, p := range expired {
		if err := root.Remove(p); err != nil {
			return i, err
		}
		// Fails as soon as a directory holds anything else.
		for d := path.Dir(p); d != "."; d = path.Dir(d) {
			if root.Remove(d) != nil {
				break
			}
		}
	}
	return len(expired), nil
}
