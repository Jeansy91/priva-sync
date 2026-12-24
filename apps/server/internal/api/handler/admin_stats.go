package handler

import (
	"context"
	"net/http"
	"time"

	"privasync/server/internal/config"
	"privasync/server/internal/model"
	"privasync/server/internal/repository"
	"privasync/server/internal/version"
)

// DiskUsageFunc returns the free and total byte count for the filesystem
// hosting dir. Injected so tests run without touching the OS.
type DiskUsageFunc func(dir string) (free, total int64, err error)

// adminStatsStore is the set of server-wide aggregates the board shows
// (ADR-0029).
type adminStatsStore interface {
	CountSyncRoots(ctx context.Context) (int, error)
	CountFiles(ctx context.Context) (live, trash int, err error)
	CountOpenConflicts(ctx context.Context) (int, error)
	SumStorageBytes(ctx context.Context) (used, trash, quota int64, err error)
	CountLogins24h(ctx context.Context) (succeeded, failed int, err error)
	CountPendingOutbox(ctx context.Context) (int, error)
	DatabaseSizeBytes(ctx context.Context) (int64, error)
	CountQuotaStates(ctx context.Context) (warning80, critical95 int, err error)
	CountShares(ctx context.Context) (total, active, withPassword int, err error)
}

// AdminStatsHandler serves the read-only admin info board.
type AdminStatsHandler struct {
	users     *repository.UserRepository
	stats     adminStatsStore
	dataDir   string
	auth      config.AuthConfig
	DiskUsage DiskUsageFunc
	StartedAt time.Time
}

func NewAdminStatsHandler(users *repository.UserRepository, stats adminStatsStore, dataDir string, auth config.AuthConfig) *AdminStatsHandler {
	return &AdminStatsHandler{
		users: users, stats: stats, dataDir: dataDir, auth: auth,
		DiskUsage: diskUsageZero,
		StartedAt: time.Now(),
	}
}

func diskUsageZero(string) (int64, int64, error) { return 0, 0, nil }

// GET /api/v1/admin/stats
func (h *AdminStatsHandler) GetStats(w http.ResponseWriter, r *http.Request) {
	ctx := r.Context()

	users, err := h.users.List(ctx)
	if err != nil {
		writeError(w, http.StatusInternalServerError, ErrInternal, "internal error")
		return
	}
	failed, err := h.users.FailedAttemptsByUser(ctx, h.auth.LoginLockoutWindow)
	if err != nil {
		failed = map[string]int{}
	}

	var total, active, admin, totp, locked int
	for _, u := range users {
		total++
		if u.IsActive {
			active++
		}
		if u.Role == model.RoleAdmin {
			admin++
		}
		if u.TOTPEnabled {
			totp++
		}
		if failed[u.Username] >= h.auth.MaxLoginAttempts {
			locked++
		}
	}

	// A statistic that cannot be read shows as zero instead of failing the
	// whole board.
	syncRoots, _ := h.stats.CountSyncRoots(ctx)
	filesLive, filesTrash, _ := h.stats.CountFiles(ctx)
	conflicts, _ := h.stats.CountOpenConflicts(ctx)
	usedSum, trashSum, quotaSum, _ := h.stats.SumStorageBytes(ctx)
	diskFree, diskTotal, _ := h.DiskUsage(h.dataDir)
	actLogins, actFailed, _ := h.stats.CountLogins24h(ctx)
	outboxPending, _ := h.stats.CountPendingOutbox(ctx)
	dbSize, _ := h.stats.DatabaseSizeBytes(ctx)
	qWarn, qCrit, _ := h.stats.CountQuotaStates(ctx)
	sharesTotal, sharesActive, sharesPwd, _ := h.stats.CountShares(ctx)

	writeJSON(w, http.StatusOK, map[string]any{
		"version": version.Version,
		"users": map[string]any{
			"total":  total,
			"active": active,
			"admin":  admin,
			"totp":   totp,
			"locked": locked,
		},
		"sync_roots": map[string]any{
			"total": syncRoots,
		},
		"files": map[string]any{
			"live":      filesLive,
			"trash":     filesTrash,
			"conflicts": conflicts,
		},
		"shares": map[string]any{
			"total":              sharesTotal,
			"active":             sharesActive,
			"password_protected": sharesPwd,
		},
		"health": map[string]any{
			"outbox_pending": outboxPending,
			"db_size_bytes":  dbSize,
			"uptime_seconds": int64(time.Since(h.StartedAt).Seconds()),
		},
		"activity_24h": map[string]any{
			"logins":        actLogins,
			"failed_logins": actFailed,
		},
		"quota_health": map[string]any{
			"warning80":  qWarn,
			"critical95": qCrit,
		},
		"storage": map[string]any{
			"used_bytes":       usedSum,
			"trash_bytes":      trashSum,
			"quota_bytes":      quotaSum,
			"disk_free_bytes":  diskFree,
			"disk_total_bytes": diskTotal,
		},
	})
}
