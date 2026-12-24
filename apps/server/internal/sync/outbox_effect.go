package sync

import (
	"encoding/json"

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
