use std::sync::atomic::{AtomicBool, Ordering};

use tauri::Emitter;

use super::SyncEngine;

/// Set while the server connection cannot be established.
static SERVER_UNREACHABLE: AtomicBool = AtomicBool::new(false);

pub(crate) fn set_server_unreachable(unreachable: bool) {
    SERVER_UNREACHABLE.store(unreachable, Ordering::Relaxed);
}

pub(super) fn server_unreachable() -> bool {
    SERVER_UNREACHABLE.load(Ordering::Relaxed)
}

/// Nothing is being transferred to a server that cannot be reached: what is
/// waiting for it shows as "offline" rather than "syncing".
fn shown_status(status: &str, unreachable: bool) -> &str {
    if unreachable && status == "syncing" { "offline" } else { status }
}

impl SyncEngine {
    /// Emit sync_status_changed with the full status object (pending_count
    /// included) so the frontend does not need a separate getSyncStatus() call.
    /// Pass an explicit `status` override (e.g. "syncing" while a cycle is
    /// running); pass "" to derive it purely from the DB.
    pub(super) fn emit_status(&self, status: &str) {
        // Counted, not listed — see `pending_counts_all`.
        let (pending_count, conflict_count) = self.db.pending_counts_all().unwrap_or((0, 0));
        let derived = if conflict_count > 0 { "conflict" }
                      else if pending_count  > 0 { "syncing" }
                      else                       { "idle" };
        let effective = if status.is_empty() { derived } else { status };
        let effective = shown_status(effective, server_unreachable());
        self.app.emit("sync_status_changed", serde_json::json!({
            "pending_count":  pending_count,
            "conflict_count": conflict_count,
            "status":         effective,
        })).ok();
    }

    pub(super) fn emit_progress(&self, root_id: &str, current: usize, total: usize, file: &str, action: &str) {
        self.app.emit("sync_progress", serde_json::json!({
            "root_id": root_id,
            "current": current,
            "total":   total,
            "file":    file,
            "action":  action,
        })).ok();
    }

    pub(super) fn emit_progress_done(&self, root_id: &str) {
        self.app.emit("sync_progress", serde_json::json!({
            "root_id": root_id,
            "current": 0,
            "total":   0,
            "file":    "",
            "action":  "done",
        })).ok();
    }

    /// Asked once per cycle, so it is answered by the database rather than by
    /// scanning a materialised list of every pending row on the system — that
    /// list is the whole root during a first sync (ADR-0056).
    pub(super) fn overall_status(&self) -> &'static str {
        // Read before the queue: a walk releases its root only after it has
        // staged everything.
        let walking = !self.active_walks.lock().unwrap().is_empty();
        status_for(self.db.pending_summary_all().ok(), walking)
    }
}

/// The settled status from `(has_conflict, has_pending)` — `None` if the
/// database could not answer — and whether any walk is in flight. An empty
/// queue means nothing while a walk is still looking for work (ADR-0096).
fn status_for(summary: Option<(bool, bool)>, walking: bool) -> &'static str {
    match summary {
        Some((true, _)) => "conflict",
        Some((false, false)) if !walking => "idle",
        // A DB error is not evidence that everything is synced; keep the
        // cycle's own "syncing" reading rather than claiming idle.
        _ => "syncing",
    }
}

#[cfg(test)]
mod tests {
    use super::{shown_status, status_for};

    #[test]
    fn waiting_for_an_unreachable_server_shows_as_offline() {
        assert_eq!(shown_status("syncing", true), "offline");
        assert_eq!(shown_status("syncing", false), "syncing");
        for status in ["idle", "conflict", "unauthenticated"] {
            assert_eq!(shown_status(status, true), status);
        }
    }

    #[test]
    fn status_matrix() {
        let cases = [
            (Some((true,  false)), false, "conflict"),
            (Some((true,  true)),  true,  "conflict"),
            (Some((false, true)),  false, "syncing"),
            (Some((false, false)), true,  "syncing"),
            (Some((false, false)), false, "idle"),
            (None,                 false, "syncing"),
        ];
        for (summary, walking, want) in cases {
            assert_eq!(status_for(summary, walking), want, "{summary:?}, walking={walking}");
        }
    }
}
