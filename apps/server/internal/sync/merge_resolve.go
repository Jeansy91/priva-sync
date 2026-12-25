package sync

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"path"
	"strings"

	"privasync/server/internal/outbox"
	"privasync/server/internal/repository"
	"privasync/server/internal/storage"
)

// mergeResolver lets a directory merge ask the database about a single file
// (ADR-0102). On a server whose folder rename was stuck, newer files can sit on
// either side of it.
func mergeResolver(ctx context.Context, stor *storage.Service, files *repository.FileRepository, ob *outbox.Repository, p RenamePayload) storage.Resolve {
	if files == nil || ob == nil {
		return nil
	}
	// Loaded once, and only when the move really has to merge.
	var others []RenamePayload
	loaded := false
	pending := func() error {
		if loaded {
			return nil
		}
		rows, err := ob.PendingStorage(ctx, false)
		if err != nil {
			return err
		}
		for _, r := range rows {
			var o RenamePayload
			if r.Kind == outbox.KindStorageDelete || r.Kind == outbox.KindStoragePrune ||
				json.Unmarshal(r.Payload, &o) != nil {
				continue
			}
			if o.UserID == p.UserID && o.RootID == p.RootID && (o.From != p.From || o.To != p.To) {
				others = append(others, o)
			}
		}
		loaded = true
		return nil
	}
	// current reports whether the bytes on disk at onDisk are what the live row
	// at rowPath describes.
	current := func(rowPath, onDisk string) (bool, error) {
		row, err := files.FindByPath(ctx, p.RootID, rowPath)
		if errors.Is(err, repository.ErrNotFound) {
			return false, nil
		}
		if err != nil {
			return false, err
		}
		if row.IsDir || len(row.ContentHash) == 0 || !stor.HasFile(p.UserID, p.RootID.String(), onDisk, row.Size) {
			return false, nil
		}
		sum, err := stor.HashFile(p.UserID, p.RootID.String(), onDisk)
		if err != nil {
			return false, err
		}
		return bytes.Equal(sum, row.ContentHash), nil
	}

	return func(from, to string, occupied bool) (storage.Verdict, error) {
		// The same files as the payload spells them, which is how rows do.
		fromPath := p.From + strings.TrimPrefix(from, path.Clean(strings.TrimLeft(p.From, "/")))
		toPath := p.To + strings.TrimPrefix(to, path.Clean(strings.TrimLeft(p.To, "/")))

		belongs, err := current(fromPath, fromPath)
		if err != nil {
			return storage.MoveIt, err
		}
		if belongs {
			// The database has this file at the source, e.g. in a new folder of
			// the old name. It stays unless the destination row wants the same
			// bytes or a pending entry still works on the source.
			wanted, err := current(toPath, fromPath)
			if err != nil {
				return storage.MoveIt, err
			}
			if err := pending(); err != nil {
				return storage.MoveIt, err
			}
			if !wanted && !anyOverlaps(others, fromPath) {
				return storage.KeepIt, nil
			}
		}
		if !occupied {
			return storage.MoveIt, nil
		}
		done, err := current(toPath, toPath)
		if err != nil || !done {
			return storage.MoveIt, err
		}
		// A pending entry that takes the file from the destination expects the
		// one that is still at the source.
		if err := pending(); err != nil {
			return storage.MoveIt, err
		}
		for _, o := range others {
			if o.From == toPath {
				return storage.MoveIt, nil
			}
		}
		return storage.SetAside, nil
	}
}

// anyOverlaps reports whether an entry reads or writes file, or a directory
// above it.
func anyOverlaps(entries []RenamePayload, file string) bool {
	within := func(a, b string) bool {
		return insideOrSame(path.Clean("/"+a), path.Clean("/"+b))
	}
	for _, e := range entries {
		for _, p := range []string{e.From, e.To} {
			if within(p, file) {
				return true
			}
		}
	}
	return false
}
