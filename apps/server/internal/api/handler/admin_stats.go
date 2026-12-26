package handler

import (
	"context"
	"log/slog"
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
	// A statistic that cannot be read does not fail the whole board: its name
	// goes into "unavailable", so that the zero sent in its place is not taken
	// for a count. The field is additive; older clients ignore it.
	unavailable := []string{}
	check := func(name string, err error) {
		if err != nil {
			slog.Warn("admin stats: statistic unavailable", "statistic", name, "error", err)
			unavailable = append(unavailable, name)
		}
	}
	failed, err := h.users.FailedAttemptsByUser(ctx, h.auth.LoginLockoutWindow)
	check("locked", err)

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

	syncRoots, err := h.stats.CountSyncRoots(ctx)
	check("sync_roots", err)
	filesLive, filesTrash, err := h.stats.CountFiles(ctx)
	check("files", err)
	conflicts, err := h.stats.CountOpenConflicts(ctx)
	check("conflicts", err)
	usedSum, trashSum, quotaSum, err := h.stats.SumStorageBytes(ctx)
	check("storage", err)
	diskFree, diskTotal, err := h.DiskUsage(h.dataDir)
	check("disk", err)
	actLogins, actFailed, err := h.stats.CountLogins24h(ctx)
	check("activity_24h", err)
	outboxPending, err := h.stats.CountPendingOutbox(ctx)
	check("outbox_pending", err)
	dbSize, err := h.stats.DatabaseSizeBytes(ctx)
	check("db_size", err)
	qWarn, qCrit, err := h.stats.CountQuotaStates(ctx)
	check("quota_health", err)
	sharesTotal, sharesActive, sharesPwd, err := h.stats.CountShares(ctx)
	check("shares", err)

	writeJSON(w, http.StatusOK, map[string]any{
		"version":     version.Version,
		"unavailable": unavailable,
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
