package sync

import (
	"context"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"syscall"

	"github.com/google/uuid"

	"privasync/server/internal/mail"
	"privasync/server/internal/outbox"
	"privasync/server/internal/repository"
	"privasync/server/internal/sse"
	"privasync/server/internal/storage"
)

// Outbox payloads. Each implements outbox.Payload so the registry binds it to
// its Kind by type — a coordinator that drifts a payload shape breaks at
// compile time, not at retry time.
//
// Rename/Copy/Trash/Untrash carry the same {user_id,root_id,from,to} shape but
// stay separate types on purpose: they are distinct storage operations (move
// vs. copy) and each owns its own schema, so one growing a field never
// disturbs the others.

// RenamePayload moves a file to a new path inside one sync root.
type RenamePayload struct {
	UserID uuid.UUID `json:"user_id"`
	RootID uuid.UUID `json:"root_id"`
	From   string    `json:"from"`
	To     string    `json:"to"`
}

func (RenamePayload) Kind() outbox.Kind { return outbox.KindStorageRename }

// CopyPayload copies a file's bytes to a second path (conflict-copy) or, with
// Tree set, a folder subtree. A tree copy duplicates exactly Entries -- the
// rows the database booked (paths relative to From, directories with a
// trailing "/") -- and nothing else that happens to lie on disk.
type CopyPayload struct {
	UserID  uuid.UUID `json:"user_id"`
	RootID  uuid.UUID `json:"root_id"`
	From    string    `json:"from"`
	To      string    `json:"to"`
	Tree    bool      `json:"tree,omitempty"`
	Entries []string  `json:"entries,omitempty"`
}

func (CopyPayload) Kind() outbox.Kind { return outbox.KindStorageCopy }

// TrashPayload moves a file from its live path into the trash area.
type TrashPayload struct {
	UserID uuid.UUID `json:"user_id"`
	RootID uuid.UUID `json:"root_id"`
	From   string    `json:"from"`
	To     string    `json:"to"`
}

func (TrashPayload) Kind() outbox.Kind { return outbox.KindStorageTrash }

// UntrashPayload restores a file from the trash area back to a live path.
type UntrashPayload struct {
	UserID uuid.UUID `json:"user_id"`
	RootID uuid.UUID `json:"root_id"`
	From   string    `json:"from"`
	To     string    `json:"to"`
}

func (UntrashPayload) Kind() outbox.Kind { return outbox.KindStorageUntrash }

// DeletePayload removes a single trashed file from disk. The DB row is
// already gone by the time the worker drains this entry — the handler only
// touches storage. Missing-on-disk is tolerated so a crash between
// PurgeTrashRecord and storage-delete stays self-healing.
type DeletePayload struct {
	UserID    uuid.UUID `json:"user_id"`
	RootID    uuid.UUID `json:"root_id"`
	TrashPath string    `json:"trash_path"`
}

func (DeletePayload) Kind() outbox.Kind { return outbox.KindStorageDelete }

// PrunePayload removes the empty directories a folder delete leaves behind.
type PrunePayload struct {
	UserID uuid.UUID `json:"user_id"`
	RootID uuid.UUID `json:"root_id"`
	From   string    `json:"from"`
}

func (PrunePayload) Kind() outbox.Kind { return outbox.KindStoragePrune }

// BuildHandlers returns the worker registry for all kinds the coordinator
// emits. Wired once in main.go.
func BuildHandlers(stor *storage.Service, hub *sse.Hub, mailer *mail.Mailer, users *repository.UserRepository, files *repository.FileRepository, ob *outbox.Repository, baseURL string) outbox.Registry {
	reg := outbox.Registry{}

	outbox.Register(reg, func(ctx context.Context, p RenamePayload) error {
		return classify(stor.Move(p.UserID, p.RootID.String(), p.From, p.To, mergeResolver(ctx, stor, files, ob, p)))
	})
	outbox.Register(reg, func(_ context.Context, p CopyPayload) error {
		if p.Tree {
			return classify(stor.CopyEntries(p.UserID, p.RootID.String(), p.From, p.To, p.Entries))
		}
		return classify(stor.CopyPath(p.UserID, p.RootID.String(), p.From, p.To))
	})
	outbox.Register(reg, func(ctx context.Context, p TrashPayload) error {
		// A folder is never trashed as a whole. Older versions queued that for
		// a mount folder, whose files stayed live.
		if files != nil && stor.IsDir(p.UserID, p.RootID.String(), p.From) {
			retired, err := retireFolderTrash(ctx, stor, files, p)
			if err != nil || retired {
				return err
			}
		}
		return classify(stor.MoveFile(p.UserID, p.RootID.String(), p.From, p.To))
	})
	outbox.Register(reg, func(_ context.Context, p UntrashPayload) error {
		return classify(stor.MoveFile(p.UserID, p.RootID.String(), p.From, p.To))
	})
	outbox.Register(reg, func(ctx context.Context, p PrunePayload) error {
		return stor.PruneEmptyDirs(p.UserID, p.RootID.String(), p.From, func(dir string) (bool, error) {
			return liveDirRow(ctx, files, p.RootID, dir)
		})
	})
	outbox.Register(reg, func(_ context.Context, p DeletePayload) error {
		if err := stor.DeleteTrash(p.UserID, p.RootID.String(), p.TrashPath); err != nil && !errors.Is(err, os.ErrNotExist) {
			return err
		}
		return nil
	})

	reg[outbox.KindSSETyped] = TypedSSEHandler(hub)
	registerMailHandlers(reg, mailer, users, ob, baseURL)

	return reg
}

// retireFolderTrash settles a trash entry whose source is a folder without
// touching a single file: live rows keep their bytes where they are, only empty
// directories go. It reports false when the trash record is a file's.
func retireFolderTrash(ctx context.Context, stor *storage.Service, files *repository.FileRepository, p TrashPayload) (bool, error) {
	retired, err := files.RetireFolderTrash(ctx, p.RootID, p.From, p.To)
	if err != nil || !retired {
		return false, err
	}
	err = stor.PruneEmptyDirs(p.UserID, p.RootID.String(), p.From, func(dir string) (bool, error) {
		return liveDirRow(ctx, files, p.RootID, dir)
	})
	return true, err
}

func liveDirRow(ctx context.Context, files *repository.FileRepository, rootID uuid.UUID, dir string) (bool, error) {
	row, err := files.FindByPath(ctx, rootID, dir)
	if errors.Is(err, repository.ErrNotFound) {
		return false, nil
	}
	return err == nil && row.IsDir, err
}

// classify marks the storage errors that a retry alone cannot resolve.
func classify(err error) error {
	for _, permanent := range []error{
		syscall.ENOTDIR, syscall.EISDIR, syscall.ENAMETOOLONG,
		fs.ErrExist, // includes ENOTEMPTY and storage.ErrMergeBlocked
		storage.ErrInvalidMove, storage.ErrInvalidUserPath,
	} {
		if errors.Is(err, permanent) {
			return fmt.Errorf("%w: %w", outbox.ErrDeterministic, err)
		}
	}
	return err
}
