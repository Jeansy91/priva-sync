package sync

import (
	"encoding/json"
	"strings"
	"syscall"

	"github.com/google/uuid"

	"privasync/server/internal/outbox"
	sseevents "privasync/server/internal/sse/events"
	"privasync/server/internal/storage"
)

// OutboxEffect tells the outbox worker which rows may be marked done together
// with their batch (ADR-0098). Wired once in main.go. A kind that is not named
// here, and a payload that does not decode, is marked done on its own.
func OutboxEffect(kind outbox.Kind, raw json.RawMessage) outbox.Effect {
	switch kind {
	case outbox.KindSSETyped:
		var p TypedSSEPayload
		if json.Unmarshal(raw, &p) != nil {
			break
		}
		eff := outbox.Effect{Deferrable: true}
		// A content-free ping: the quota it announces was committed before the
		// batch was claimed, so one per user and batch says as much as many.
		if p.Type == (sseevents.QuotaUpdated{}).EventName() {
			eff.Once = p.Type + "/" + p.UserID.String()
		}
		return eff
	case outbox.KindStorageRename, outbox.KindStorageCopy,
		outbox.KindStorageTrash, outbox.KindStorageUntrash:
		// The four payloads share this shape.
		var p RenamePayload
		if json.Unmarshal(raw, &p) != nil {
			break
		}
		return outbox.Effect{
			// Safe to run again: a move out of a staging file or into the
			// trash (storage.MoveFile). A plain move and an untrash would fail
			// forever once done; a copy is rare enough not to matter.
			Deferrable: kind == outbox.KindStorageTrash ||
				(kind == outbox.KindStorageRename && storage.IsStagingPath(p.From)),
			Paths: []string{diskPath(p.UserID, p.RootID, p.From), diskPath(p.UserID, p.RootID, p.To)},
		}
	case outbox.KindStoragePrune:
		var p PrunePayload
		if json.Unmarshal(raw, &p) != nil {
			break
		}
		// Only empty directories are removed, so running it again is harmless.
		return outbox.Effect{Deferrable: true, Paths: []string{diskPath(p.UserID, p.RootID, p.From)}}
	case outbox.KindStorageDelete:
		var p DeletePayload
		if json.Unmarshal(raw, &p) != nil {
			break
		}
		// A missing file counts as deleted.
		return outbox.Effect{Deferrable: true, Paths: []string{diskPath(p.UserID, p.RootID, p.TrashPath)}}
	}
	return outbox.Effect{}
}

func diskPath(userID, rootID uuid.UUID, p string) string {
	return userID.String() + "/" + rootID.String() + "/" + p
}

// OutboxHolds tells the outbox worker what a failed row still needs (ADR-0102).
// Without a source there is nothing left to do. A directory merge that is only
// blocked by taken destinations needs the files still at its source; everything
// else needs its paths as a whole, so that nothing new gets into the source
// before the row has run. Wired once in main.go.
func OutboxHolds(stor *storage.Service) func(outbox.Kind, json.RawMessage, string) ([]string, bool) {
	return func(kind outbox.Kind, raw json.RawMessage, lastError string) ([]string, bool) {
		paths := OutboxEffect(kind, raw).Paths
		var p RenamePayload
		if kind == outbox.KindStorageDelete || kind == outbox.KindStoragePrune || json.Unmarshal(raw, &p) != nil {
			return paths, false
		}
		rels, exists := stor.Held(p.UserID, p.RootID.String(), p.From)
		if !exists {
			return nil, true
		}
		if !strings.Contains(lastError, storage.ErrMergeBlocked.Error()) {
			return paths, false
		}
		held := make([]string, 0, 2*len(rels))
		for _, rel := range rels {
			held = append(held,
				diskPath(p.UserID, p.RootID, p.From+"/"+rel),
				diskPath(p.UserID, p.RootID, p.To+"/"+rel))
		}
		return held, false
	}
}

// OutboxBlocker tells the outbox worker which file keeps a failed move or copy
// from creating the directories of its destination. Wired once in main.go.
func OutboxBlocker(stor *storage.Service) func(outbox.Kind, json.RawMessage, string) string {
	return func(kind outbox.Kind, raw json.RawMessage, lastError string) string {
		var p RenamePayload
		if kind == outbox.KindStorageDelete || kind == outbox.KindStoragePrune ||
			!strings.Contains(lastError, syscall.ENOTDIR.Error()) || json.Unmarshal(raw, &p) != nil {
			return ""
		}
		file, ok := stor.FileAbove(p.UserID, p.RootID.String(), p.To)
		if !ok {
			return ""
		}
		return diskPath(p.UserID, p.RootID, file)
	}
}
