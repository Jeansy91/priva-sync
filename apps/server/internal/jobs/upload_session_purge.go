package jobs

import (
	"context"
	"log/slog"
	"time"

	"privasync/server/internal/repository"
	"privasync/server/internal/storage"
)

const uploadSessionPurgeInterval = 24 * time.Hour

// RunUploadSessionMaintenance sweeps expired upload sessions once at startup
// and then every uploadSessionPurgeInterval until ctx is done. It is not in
// the Registry: there is no admin trigger.
func RunUploadSessionMaintenance(ctx context.Context, uploads *repository.UploadRepository, stor *storage.Service) {
	purgeUploadSessions(ctx, uploads, stor)
	ticker := time.NewTicker(uploadSessionPurgeInterval)
	defer ticker.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
			purgeUploadSessions(ctx, uploads, stor)
		}
	}
}

func purgeUploadSessions(ctx context.Context, uploads *repository.UploadRepository, stor *storage.Service) {
	sessions, err := uploads.ListExpiredSessions(ctx, time.Now())
	if err != nil {
		slog.Error("session purge: listing failed", "error", err)
		return
	}
	purged := 0
	staging := 0
	for _, s := range sessions {
		_ = stor.DeleteChunkDir(s.ID)
		// The staging copy is written next to the target and renamed onto it,
		// so a session that never completed leaves a full-size copy behind.
		if n, err := stor.PurgeStagingFor(s.UserID, s.SyncRootID.String(), s.Path); err != nil {
			slog.Warn("session purge: staging cleanup failed", "session_id", s.ID, "error", err)
		} else {
			staging += n
		}
		if err := uploads.DeleteSession(ctx, s.ID); err != nil {
			slog.Warn("session purge: record delete failed", "session_id", s.ID, "error", err)
			continue
		}
		purged++
	}
	if purged > 0 {
		slog.Info("upload session purge complete", "purged", purged, "staging_files", staging)
	}

	// Chunk directories can outlive their session — an interrupted purge, a row
	// removed without its bytes. Nothing else collects them, and each holds a
	// full copy of an abandoned upload.
	live, err := uploads.ListSessionIDs(ctx)
	if err != nil {
		slog.Error("session purge: listing live sessions failed", "error", err)
		return
	}
	liveIDs := make(map[string]struct{}, len(live))
	for _, id := range live {
		liveIDs[id.String()] = struct{}{}
	}
	if removed, err := stor.PurgeOrphanChunkDirs(liveIDs); err != nil {
		slog.Warn("session purge: orphaned chunk cleanup failed", "error", err)
	} else if removed > 0 {
		slog.Info("orphaned chunk directories removed", "count", removed)
	}
}
