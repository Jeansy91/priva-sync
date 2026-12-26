// Package delivery opens stored files for handing their bytes out. A rename,
// trash or copy reaches the disk only when the outbox runs it, so until then a
// path can hold another file than its row describes (ADR-0104). Every endpoint
// that serves content goes through Open.
package delivery

import (
	"context"
	"errors"
	"fmt"
	"os"

	"github.com/google/uuid"

	"privasync/server/internal/model"
	"privasync/server/internal/storage"
)

// ErrNotReady means the disk does not (yet) hold the bytes of the path. It is
// answered like a file that is not there.
var ErrNotReady = errors.New("delivery: content not ready")

// Index answers from the database whether a path may be read
// (*repository.FileRepository).
type Index interface {
	Deliverable(ctx context.Context, syncRootID uuid.UUID, path string, row *model.File) (bool, error)
}

// Open returns a handle on the content of path in ownerID's sync root. row is
// the live file row at path; nil for content without one (conflict copies).
//
// The check runs before and after opening: before, so that a pending row which
// completes right after the open cannot pass; after, so that a change committed
// in between is seen. Files are only ever replaced by rename, so the handle
// keeps the checked content. The caller closes it.
func Open(
	ctx context.Context,
	idx Index,
	stor *storage.Service,
	ownerID, rootID uuid.UUID,
	path string,
	row *model.File,
) (*os.File, error) {
	if err := check(ctx, idx, rootID, path, row); err != nil {
		return nil, err
	}
	f, err := stor.Open(ownerID, rootID.String(), path)
	if err != nil {
		return nil, fmt.Errorf("%w: %v", ErrNotReady, err)
	}
	err = check(ctx, idx, rootID, path, row)
	if err == nil {
		info, serr := f.Stat()
		if serr != nil || !info.Mode().IsRegular() || (row != nil && info.Size() != row.Size) {
			err = ErrNotReady
		}
	}
	if err != nil {
		_ = f.Close()
		return nil, err
	}
	return f, nil
}

func check(ctx context.Context, idx Index, rootID uuid.UUID, path string, row *model.File) error {
	ok, err := idx.Deliverable(ctx, rootID, path, row)
	if err != nil {
		return fmt.Errorf("delivery check: %w", err)
	}
	if !ok {
		return ErrNotReady
	}
	return nil
}
