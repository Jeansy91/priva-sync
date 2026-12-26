package storage

import (
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path"
	"path/filepath"
	"strings"
	"sync"

	"github.com/google/uuid"
)

// Verdict says what a directory merge does with one source file.
type Verdict int

const (
	// MoveIt moves the file; an occupied destination stays untouched and the
	// move reports it.
	MoveIt Verdict = iota
	// KeepIt leaves the file at its source.
	KeepIt
	// SetAside parks the file under supersededDir: the destination already
	// holds the current content.
	SetAside
)

// Resolve decides about one file of a merge. from and to are its paths in the
// sync root, occupied tells whether something sits at to.
type Resolve func(from, to string, occupied bool) (Verdict, error)

// ErrMergeBlocked reports a directory merge that moved everything it could: the
// entries still at the source have their destination taken.
var ErrMergeBlocked = fmt.Errorf("merging directory: entries exist at the destination: %w", fs.ErrExist)

// ErrInvalidMove reports a directory move that no retry can perform.
var ErrInvalidMove = errors.New("invalid directory move")

// supersededDir keeps the bytes of superseded files. No row points there, and
// recovery skips it: the directory above a file is no deletion timestamp.
const supersededDir = TrashDirName + "/.superseded"

// Move renames a file or directory inside one sync root. A file behaves like
// MoveFile. A directory is merged into whatever is already at toPath: a file
// there is never overwritten, staging and temp files stay where their pending
// upload expects them, and emptied source directories are removed. Running it
// again after an interruption moves what is left (ADR-0102).
func (s *Service) Move(userID uuid.UUID, rootID, fromPath, toPath string, resolve Resolve) error {
	src, err := s.safePath(userID, rootID, fromPath)
	if err != nil {
		return fmt.Errorf("invalid source path: %w", err)
	}
	if info, err := os.Lstat(src); err != nil || !info.IsDir() {
		return s.moveEntry(userID, rootID, fromPath, toPath)
	}
	if _, err := s.safePath(userID, rootID, toPath); err != nil {
		return fmt.Errorf("invalid destination path: %w", err)
	}
	from, to := cleanRel(fromPath), cleanRel(toPath)
	for _, p := range []string{from, to} {
		if p == "." || p == TrashDirName || strings.HasPrefix(p, TrashDirName+"/") {
			return fmt.Errorf("%w: path %q", ErrInvalidMove, p)
		}
	}
	if strings.HasPrefix(to+"/", from+"/") && to != from {
		return fmt.Errorf("%w: destination inside source", ErrInvalidMove)
	}

	// Opened at the sync root, so no symlink leads a write out of it.
	root, err := os.OpenRoot(s.rootDir(userID, rootID))
	if err != nil {
		return fmt.Errorf("opening sync root: %w", err)
	}
	defer root.Close()

	// The same directory under another spelling (case-insensitive volume).
	if a, errA := root.Lstat(from); errA == nil {
		if b, errB := root.Lstat(to); errB == nil && os.SameFile(a, b) {
			return root.Rename(from, to)
		}
	}
	if err := root.MkdirAll(path.Dir(to), 0755); err != nil {
		return fmt.Errorf("creating destination directories: %w", err)
	}
	m := merge{root: root, resolve: resolve, dirs: &s.dirs}
	if err := m.dir(from, to); err != nil {
		return err
	}
	if m.blocked {
		return ErrMergeBlocked
	}
	return nil
}

type merge struct {
	root    *os.Root
	resolve Resolve
	dirs    *sync.RWMutex // Service.dirs
	blocked bool          // something stayed behind because its destination is taken
}

// claim moves from as a whole if it can, or else makes sure to is a directory to
// move the entries into (descend). No staging file is created in between.
func (m *merge) claim(from, to string) (descend bool, err error) {
	m.dirs.Lock()
	defer m.dirs.Unlock()
	info, err := m.root.Lstat(to)
	switch {
	case errors.Is(err, os.ErrNotExist):
		if !m.holdsStaging(from) {
			return false, m.root.Rename(from, to)
		}
		return true, m.root.Mkdir(to, 0755)
	case err != nil:
		return false, err
	case !info.IsDir():
		m.blocked = true
		return false, nil
	}
	return true, nil
}

// removeSource removes the emptied source directory. Fails as long as something
// is left inside, which is intended.
func (m *merge) removeSource(from string) {
	m.dirs.Lock()
	defer m.dirs.Unlock()
	_ = m.root.Remove(from)
}

func (m *merge) dir(from, to string) error {
	descend, err := m.claim(from, to)
	if err != nil || !descend {
		return err
	}

	entries, err := fs.ReadDir(m.root.FS(), from)
	if err != nil {
		return err
	}
	for _, e := range entries {
		src, dst := from+"/"+e.Name(), to+"/"+e.Name()
		if e.IsDir() {
			err = m.dir(src, dst)
		} else if !IsReservedSegment(e.Name()) {
			err = m.file(src, dst)
		}
		if err != nil {
			return err
		}
	}
	m.removeSource(from)
	return nil
}

func (m *merge) file(from, to string) error {
	info, err := m.root.Lstat(to)
	if err == nil && info.IsDir() {
		// Leftover directories without a single file do not count.
		m.removeEmptyTree(to)
		_, err = m.root.Lstat(to)
	}
	if err != nil && !errors.Is(err, os.ErrNotExist) {
		return err
	}
	occupied := err == nil

	verdict := MoveIt
	if m.resolve != nil {
		if verdict, err = m.resolve(from, to, occupied); err != nil {
			return err
		}
	}
	switch {
	case verdict == KeepIt:
		return nil
	case verdict == SetAside:
		aside := supersededDir + "/" + path.Dir(from) + "/" + uuid.NewString()
		if err := m.root.MkdirAll(aside, 0755); err != nil {
			return err
		}
		return m.root.Rename(from, aside+"/"+path.Base(from))
	case occupied:
		m.blocked = true
		return nil
	}
	return m.root.Rename(from, to)
}

func (m *merge) holdsStaging(dir string) bool {
	found := false
	_ = fs.WalkDir(m.root.FS(), dir, func(_ string, d fs.DirEntry, err error) error {
		// An unreadable tree is merged entry by entry, which reports it.
		if err != nil || (!d.IsDir() && IsReservedSegment(d.Name())) {
			found = true
			return fs.SkipAll
		}
		return nil
	})
	return found
}

// removeEmptyTree removes dir and its subdirectories as far as they are empty.
func (m *merge) removeEmptyTree(dir string) {
	entries, err := fs.ReadDir(m.root.FS(), dir)
	if err != nil {
		return
	}
	for _, e := range entries {
		if e.IsDir() {
			m.removeEmptyTree(dir + "/" + e.Name())
		}
	}
	_ = m.root.Remove(dir)
}

// PruneEmptyDirs removes dirPath and the directories below it as far as they
// are empty and keep does not claim them. It never removes a file.
func (s *Service) PruneEmptyDirs(userID uuid.UUID, rootID, dirPath string, keep func(dir string) (bool, error)) error {
	if _, err := s.safePath(userID, rootID, dirPath); err != nil {
		return fmt.Errorf("invalid path: %w", err)
	}
	rel := cleanRel(dirPath)
	if rel == "." || rel == TrashDirName || strings.HasPrefix(rel, TrashDirName+"/") {
		return fmt.Errorf("invalid directory to prune %q", rel)
	}
	root, err := os.OpenRoot(s.rootDir(userID, rootID))
	if errors.Is(err, os.ErrNotExist) {
		return nil
	}
	if err != nil {
		return fmt.Errorf("opening sync root: %w", err)
	}
	defer root.Close()
	// A file or link at the path, or nothing at all: nothing to prune.
	if info, err := root.Lstat(rel); err != nil || !info.IsDir() {
		return nil
	}
	// Spelled like dirPath, which is how the rows below it are.
	prefix := strings.TrimSuffix(dirPath, "/")

	var prune func(dir string) error
	prune = func(dir string) error {
		entries, err := fs.ReadDir(root.FS(), dir)
		if err != nil {
			return err
		}
		for _, e := range entries {
			if e.IsDir() {
				if err := prune(dir + "/" + e.Name()); err != nil {
					return err
				}
			}
		}
		kept, err := keep(prefix + strings.TrimPrefix(dir, rel))
		if err != nil || kept {
			return err
		}
		_ = root.Remove(dir) // fails as long as something is inside
		return nil
	}
	return prune(rel)
}

// clearFilelessTree makes room for a file at filePath where a directory tree
// without a single file was left behind (ADR-0102). A tree holding anything
// else stays as it is. Best effort: the rename that follows reports what is
// still in the way.
func (s *Service) clearFilelessTree(userID uuid.UUID, rootID, filePath string) {
	if _, err := s.safePath(userID, rootID, filePath); err != nil {
		return
	}
	rel := cleanRel(filePath)
	if rel == "." || rel == TrashDirName {
		return
	}
	root, err := os.OpenRoot(s.rootDir(userID, rootID))
	if err != nil {
		return
	}
	defer root.Close()
	if info, err := root.Lstat(rel); err != nil || !info.IsDir() {
		return
	}
	fileless := fs.WalkDir(root.FS(), rel, func(_ string, d fs.DirEntry, err error) error {
		if err == nil && !d.IsDir() {
			err = fs.ErrExist
		}
		return err
	}) == nil
	if fileless {
		(&merge{root: root}).removeEmptyTree(rel)
	}
}

// Held lists what a pending move of fromPath still has at its source: the paths
// of the files below a directory, nil for a file. Staging and temp files
// are left out. exists is false when nothing is there.
func (s *Service) Held(userID uuid.UUID, rootID, fromPath string) (rels []string, exists bool) {
	abs, err := s.safePath(userID, rootID, fromPath)
	if err != nil {
		return nil, false
	}
	info, err := os.Lstat(abs)
	if errors.Is(err, os.ErrNotExist) {
		return nil, false
	}
	if err != nil || !info.IsDir() {
		return nil, true
	}
	_ = filepath.WalkDir(abs, func(p string, d fs.DirEntry, err error) error {
		if err != nil || d.IsDir() || IsReservedSegment(d.Name()) {
			return nil
		}
		if rel, rerr := filepath.Rel(abs, p); rerr == nil {
			rels = append(rels, filepath.ToSlash(rel))
		}
		return nil
	})
	return rels, true
}

// cleanRel turns a validated sync-root path into the form os.Root takes.
func cleanRel(p string) string {
	return path.Clean(strings.TrimLeft(filepath.ToSlash(p), "/"))
}
