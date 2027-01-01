//! Server change reconciliation: pull `/changes`, apply them locally, and
//! retry persistent failures from `failed_server_changes`.
//!
//! Anything that turns server-side state into local-disk state lives here:
//! downloads, deletions, conflict copies, and the failure-retry sweep.

use crate::db::{DeleteDirection, SyncStatus};
use std::path::Path;
use std::time::UNIX_EPOCH;
use anyhow::Result;
use tracing::{debug, info, warn};
use tauri::Emitter;

use crate::cloud_files::{self, PlaceholderInfo};
use crate::db::SyncRootEntry;
use super::local_fs::{LocalFs, Stamp, SystemFs};
use crate::db::LocalDb;
use super::{mark_server_initiated_remove, moves, refresh_identity, LocalChange, SyncEngine, adopt_server_files, apply_server_dir_entry, hash_file, TransferOp, CHANGES_PAGE_LIMIT, RETRY_STAT_BATCH_SIZE, Progress};
use super::engine_placeholders::record_dirty_dirs;
use super::predicates::{detect_renames, merge_prefix_moves, RenamePlan};
use super::retry::{compute_next_retry, with_retry};
use super::paths::{
    canonicalize_server_path, check_server_path, resolve_row_path, skip_linked_rel,
    make_conflict_path, takes_over_nfc_file, vet_server_path,
};
use super::ignore::IgnoreMatcher;
use super::failure::{record_failure, materialise_conflict};
use super::download::{stage_download, ExpectedContent};
use super::reconcile_decide::{decide_server_change, is_own_echo, LocalState, ServerChangeAction};
use super::transfer_decide::{probe_local, LocalPresence};
use super::reconcile_incoming_delete::{settle_incoming_deletes, Taken};
use super::transfer::hold_bulk_delete;
use super::retry_decide::{decide_retry_outcome, RetryOutcome};

impl SyncEngine {
    /// First sync of a (re-)added root: adopt pre-existing local files that
    /// already match the server instead of blind-uploading them. A fresh
    /// `root.id` has an empty file index, so `reconcile_local` would otherwise
    /// stage every on-disk file as a brand-new upload; with no known
    /// server_version those uploads carry no If-Match and the server treats
    /// each blind write to an existing path as a real conflict (loser copy +
    /// notification per file). Runs only on the very first cycle for this root
    /// — no changes cursor yet — and only adds knowledge (synced rows with the
    /// server_version), never touches disk. Best-effort: a failure just falls
    /// back to the historical behaviour.
    pub(super) async fn adopt_on_first_sync(&self, root: &SyncRootEntry) -> Result<()> {
        if !Path::new(&root.local_path).is_dir() {
            return Ok(());
        }

        // One feed for both kinds: the seq cursor lives under
        // `changes_cursor_*` whether the root is owned or mounted.
        if self.db.config_get(&format!("changes_cursor_{}", root.id))?.is_some() {
            return Ok(());
        }

        // The changes cursor only appears once the first cycle reaches its
        // downloads, behind an upload pass that takes hours on a first sync.
        // A start before that runs this again, so it keeps its own position
        // and resumes from the last page it finished instead of re-reading
        // the whole feed.
        let adopt_key = format!("adopt_cursor_{}", root.id);
        let mut cursor: i64 = self.db.config_get(&adopt_key)?
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        loop {
            let page = self.api
                .call_client(|c| async move {
                    c.read().await
                        .get_changes_page(&root.server_root_id, cursor, CHANGES_PAGE_LIMIT, root.is_mount())
                        .await
                })
                .await?;
            let (next_cursor, should_continue) = next_pagination_step(cursor, &page);

            if !page.changes.is_empty() {
                // Hashing reads every adopted file in full — blocking I/O
                // that has no business on an executor thread.
                let db       = self.db.clone();
                let root_blk = root.clone();
                let changes  = page.changes;
                let adopted = tokio::task::spawn_blocking(move || {
                    adopt_server_files(&db, &root_blk, &changes)
                })
                .await
                .map_err(|e| anyhow::anyhow!("spawn_blocking: {e}"))??;
                if adopted > 0 {
                    info!("adopted {adopted} pre-existing file(s) for '{}' on first sync \
                           — skipping blind re-upload", root.name);
                }
            }

            cursor = next_cursor;
            self.db.config_set(&adopt_key, &cursor.to_string())?;
            if !should_continue {
                break;
            }
        }
        Ok(())
    }

    pub(super) async fn process_downloads(&self, root: &SyncRootEntry) -> Result<()> {
        // Rows of a move the server has not heard of already stand at their new
        // paths; pulling now, the retry sweep included, would recreate the old
        // ones (ADR-0101).
        if !root.read_only && moves::has_remote_work(&self.db, &root.id) {
            info!("'{}': server moves outstanding, pull waits", root.name);
            return Ok(());
        }

        // Erst die offenen Retry-Faelle aus failed_server_changes abarbeiten,
        // damit ein vorher fehlgeschlagener Server-Change nicht weiter blockiert.
        // Ergebnis ist best-effort — falls das DB-Setup nicht da ist, weiter.
        if let Err(e) = self.retry_failed_server_changes(root).await {
            warn!("failed_server_changes retry sweep error for '{}': {e:#}", root.name);
        }

        self.process_downloads_paged(root).await
    }

    /// Keyset-paginated feed on a monotonic seq cursor (ADR-0036), for owned
    /// roots and Shared Mounts alike. Pages until the server signals no more
    /// (`next_cursor` absent), persisting the cursor after every page —
    /// including an all-caught-up empty page — so a crash mid-catch-up
    /// resumes instead of restarting, and a fully-synced root doesn't re-run
    /// adopt_on_first_sync forever. A cross-page rename's tombstone can be
    /// staged (`pending_incoming_delete`) before its live counterpart
    /// on a later page is seen; that is safe to advance past because staging
    /// is already durable in the DB and `rename_file` clears the flag if the
    /// row turns out to have moved — nothing here holds the delete in
    /// memory the way the removed cross-page tombstone deferral once did.
    ///
    /// Mounts had their own unpaginated, timestamp-based path until they moved onto the shared seq feed. Its
    /// cursor was a wallclock value, so a backwards clock correction could
    /// hide a change from a client that had already moved past that instant —
    /// silent divergence rather than a visible error.
    async fn process_downloads_paged(&self, root: &SyncRootEntry) -> Result<()> {
        let mut cursor: i64 = self.db
            .config_get(&format!("changes_cursor_{}", root.id))?
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let is_mount = root.is_mount();
        // Denominator for the inbound bulk-delete guard, snapshotted
        // once so a wave being staged over several pages this cycle doesn't
        // shrink its own ratio as it goes — same reasoning as the outbound
        // guard's `total_tracked` (ADR-0064).
        let total_tracked = self.db.count_tracked_files(&root.id).unwrap_or(0);
        let mut taken = Taken::default();

        loop {
            let page = self.api
                .call_client(|c| async move {
                    c.read().await
                        .get_changes_page(&root.server_root_id, cursor, CHANGES_PAGE_LIMIT, is_mount)
                        .await
                })
                .await?;

            // The watcher and the walk keep noticing moves while a page is on
            // its way; the rows are then ahead of it, and it would take the
            // file back. The cursor stays, so the page comes again.
            if !root.read_only && !another_page(&self.db, &root.id) {
                return Ok(());
            }

            // A page can hold only a directory-move event and no ordinary
            // file changes (ADR-0065: the move's own rows no longer bump
            // seq), so "caught up" must check both sources.
            let caught_up = page.changes.is_empty() && page.moves.is_empty();
            if !caught_up
                && !self.apply_changes_batch(root, &page.changes, &page.moves, &mut taken).await?
            {
                // Cut short: the cursor stays on this page.
                self.emit_progress_done(&root.id);
                return Ok(());
            }
            let (next_cursor, should_continue) = next_pagination_step(cursor, &page);
            cursor = next_cursor;

            // Unconditional — do not re-gate this on any future deferral
            // mechanism without re-deriving why. It was gated on a tombstone
            // deferral buffer once (an earlier mechanism, since removed);
            // that gate silently broke per-page crash recovery for the
            // buffer's entire lifetime, since the common case (nothing
            // deferred) never persisted until the very last page.
            let _ = self.db.config_set(
                &format!("changes_cursor_{}", root.id), &cursor.to_string(),
            );
            settle_move_echoes(&self.db, &root.id, &page.moves);

            // Inbound bulk-delete guard: checked after every page
            // against the durable staged count (`RemoveLocal` now stages via
            // `mark_pending_incoming_delete` instead of applying immediately
            // — see that action's arm below), so a wave spanning more pages
            // than `BULK_DELETE_ABSOLUTE_THRESHOLD` can never sneak through
            // in per-page instalments the way the outbound guard does for uploads.
            // A confirmation covers the entries its dialog counted, not what a
            // later page adds (ADR-0109).
            if let Some(pending) =
                hold_bulk_delete(&self.db, &root.id, DeleteDirection::Incoming, total_tracked)?
            {
                warn!(
                    "inbound bulk-delete guard triggered for '{}': {pending} of {total_tracked} files \
                     staged for deletion — auto-pausing root, awaiting user decision",
                    root.name,
                );
                self.app.emit("sync:bulk_delete_warning", serde_json::json!({
                    "root_id":      root.id,
                    "root_name":    root.name,
                    "delete_count": pending,
                    "total_count":  total_tracked,
                    "direction":    "incoming",
                })).ok();
                self.os_notify(
                    "PrivaSync — Massenlöschung erkannt",
                    &format!(
                        "{}: {pending} von {total_tracked} Dateien zur Löschung markiert. Sync pausiert — bitte bestätigen.",
                        root.name,
                    ),
                );
                // Nothing staged this cycle is applied — the rows stay
                // `pending_incoming_delete`, untouched on disk, exactly
                // like the outbound guard leaves its own batch unsent.
                return Ok(());
            }

            if !should_continue {
                break;
            }
            if !another_page(&self.db, &root.id) {
                // Without the settlement below: a live entry on a page not yet
                // read may be what keeps a staged path.
                return Ok(());
            }
        }

        let (outcome, still_there) = settle_incoming_deletes(
            &self.db, &SystemFs, &self.api, &self.server_initiated_removes, root,
        )
        .await?;
        for entry in &still_there {
            self.apply_one_change(root, entry, &taken).await;
        }
        for (rel, conflict_copy) in &outcome.rescued {
            self.app.emit("sync_conflict", serde_json::json!({
                "path":          rel,
                "conflict_copy": conflict_copy.to_string_lossy(),
                "reason":        "parent_deleted_on_server",
            })).ok();
        }
        if !outcome.applied_paths.is_empty() {
            for path in &outcome.applied_paths {
                self.record_transfer(TransferOp::Deleted, path, &root.name);
            }
            info!("applied {} inbound delete(s) for '{}'", outcome.applied_paths.len(), root.name);
        }
        Ok(())
    }

    /// Apply one batch of server changes: rename detection, then per-entry
    /// download/delete/conflict with failure recording and progress emits.
    /// Shared by every page of the changes feed, owned root or Shared Mount
    /// alike (ADR-0036).
    async fn apply_changes_batch(
        &self,
        root:     &SyncRootEntry,
        changes:  &[crate::api::ServerFileEntry],
        moves:    &[crate::api::PrefixMoveEvent],
        taken:    &mut Taken,
    ) -> Result<bool> {
        let total = changes.len();
        info!("processing {} server change(s) for '{}'", total, root.name);

        // Recognise server-side renames by file id before the per-entry loop:
        // a moved row keeps its id at the new path while a tombstone marks the
        // old one. Moving the local file in place (instead of download-new +
        // delete-old) avoids re-transferring the bytes and the historical
        // duplicate-on-rename. Detection degrades gracefully — rows
        // without a backfilled server id simply fall through to download.
        //
        // ADR-0065 directory-move events fold into the same plan: they need
        // no id lookup (old_prefix/new_prefix already name both sides), so
        // they run through the identical apply_renames loop without any
        // separate client-side apply path.
        let plan = match self.db.list_server_file_ids(&root.id) {
            Ok(local) => detect_renames(&local, changes),
            Err(e) => {
                warn!("rename detection skipped for '{}': {e:#}", root.name);
                RenamePlan::default()
            }
        };
        let mut plan = merge_prefix_moves(plan, moves);
        // A rename that cannot be mirrored leaves its entries to be applied
        // one by one.
        plan.forget_where(|old, new| refuses_rename(&self.db, &SystemFs, root, old, new));
        if !self.apply_renames(root, &plan, moves).await {
            return Ok(false);
        }
        // Folder moves of our own coming back: a version the answer to one did
        // not reach is made up for here.
        let own: Vec<&str> = moves.iter()
            .filter(|e| self.db.move_echoes(&root.id, &e.old_prefix, &e.new_prefix).unwrap_or(0) > 0)
            .map(|e| e.new_prefix.as_str())
            .collect();
        if let Err(e) = moves::heal_moved_versions(&self.db, &self.api, root, &own).await {
            warn!("cannot check the versions under {} moved folder(s): {e:#}", own.len());
        }
        // After the renames: a folder move brings the rows to where they are meant.
        taken.note(&self.db, &root.id, changes, moves)?;

        let mut progress = Progress::new();
        for (i, entry) in changes.iter().enumerate() {
            if progress.due() {
                info!("'{}': {i}/{total} server change(s) processed", root.name);
            }
            if settled_by_rename(&self.db, &root.id, &plan, entry) {
                continue;
            }

            if !root.read_only && !another_page(&self.db, &root.id) {
                return Ok(false);
            }
            let action = if entry.is_deleted { "delete" } else { "download" };
            self.emit_progress(&root.id, i + 1, total, &entry.path, action);
            let applied = self.apply_one_change(root, entry, taken).await;
            // Per-file Done — UI raeumt den aktiven Slot auf.
            self.emit_progress(&root.id, i + 1, total, &entry.path, "file_done");
            if !applied {
                return Ok(false);
            }
        }

        self.emit_progress_done(&root.id);
        Ok(root.read_only || another_page(&self.db, &root.id))
    }

    /// Apply a single feed entry, recording a retryable failure instead of
    /// propagating one: the cursor moves on regardless, so a lost entry would
    /// never come back on its own. `false` when it was not applied because of
    /// a local move; then the cursor must not pass it.
    async fn apply_one_change(&self, root: &SyncRootEntry, entry: &crate::api::ServerFileEntry, taken: &Taken) -> bool {
        // Every server change touches the entry's parent chain on disk —
        // creating, replacing or removing something inside it — which is
        // exactly what clears those directories' Explorer status. Recorded up
        // front so a partially-applied change still gets its folders settled.
        // Only a vetted path: it is joined onto the sync folder later.
        let base = Path::new(&root.local_path);
        if let Some(path) = vet_server_path(base, &entry.path, crate::long_paths::enabled()) {
            self.mark_dirs_dirty(&root.id, &path, entry.is_dir && !entry.is_deleted);
        }

        if let Err(e) = self.apply_server_change(root, entry, Some(taken)).await {
            // The page comes again as a whole: nothing to note about one entry.
            if e.is::<PageOutdated>() {
                return false;
            }
            record_failure(
                "apply change", "server_change", &entry.path, &e, 1,
                |next_retry| {
                    let _ = self.db.record_failed_server_change(
                        &root.id, &entry.path, &e.to_string(), next_retry,
                    );
                },
                |payload| { self.app.emit("sync_failure", payload).ok(); },
            );
        } else if !entry.is_deleted {
            // Backfill the server id so future renames of this row are
            // detected by identity. Cheap no-op when already set.
            let _ = self.db.set_server_file_id(&root.id, &entry.path, &entry.id);
        }
        true
    }

    /// Mirror server-side renames onto the local disk + DB. For each
    /// `(old, new)` (parent-first), move the file when its source still exists
    /// and the destination is free; a child whose ancestor already relocated
    /// the subtree is then a no-op on both sides — the filesystem move took
    /// its bytes and `rename_file` took its row, since that rewrites the whole
    /// subtree rather than the named row alone. The vacated path is marked
    /// server-initiated so the watcher's Deleted event is suppressed (the
    /// created side is suppressed by the server_hash check in stage_upload,
    /// since the DB row already carries the path + hash). Failures are logged
    /// and left for the normal download+tombstone path on the next cycle.
    async fn apply_renames(
        &self,
        root:  &SyncRootEntry,
        plan:  &RenamePlan,
        moves: &[crate::api::PrefixMoveEvent],
    ) -> bool {
        let matcher = IgnoreMatcher::from_patterns(&self.db.get_ignore_patterns().unwrap_or_default());
        let long_paths = crate::long_paths::enabled();
        let mut progress = Progress::new();
        for (i, (old, new)) in plan.renames.iter().enumerate() {
            if progress.due() {
                info!("'{}': {i}/{} server rename(s) processed", root.name, plan.renames.len());
            }
            let earlier = earlier_in_page(&plan.renames, i);
            if !root.read_only && !another_page(&self.db, &root.id) {
                return false;
            }
            let prefix_move = moves.iter().any(|m| m.old_prefix == *old && m.new_prefix == *new);
            let (db, root_blk, matcher) = (self.db.clone(), root.clone(), matcher.clone());
            let removes = self.server_initiated_removes.clone();
            let (old, new) = (old.clone(), new.clone());
            // Off the workers: re-pointing placeholders calls into Cloud Files.
            let applied = moves::blocking(move || {
                Ok(mirror_server_rename(
                    &db, &SystemFs, &root_blk, &matcher, (&old, &new), earlier, prefix_move, long_paths,
                    // Suppress the watcher delete for the path we are vacating.
                    |old| mark_server_initiated_remove(&removes, &root_blk.id, old),
                ))
            })
            .await
            .unwrap_or_else(|e| {
                warn!("rename failed: {e:#}");
                None
            });
            let Some((old, new)) = applied else {
                // Refused only just now: take the page again.
                if !root.read_only && !another_page(&self.db, &root.id) {
                    return false;
                }
                continue;
            };
            self.record_transfer(TransferOp::Renamed, &new, &root.name);
            // Both ends of the move lost a child resp. gained one.
            self.mark_dirs_dirty(&root.id, &old, false);
            self.mark_dirs_dirty(&root.id, &new, false);
            info!("renamed locally (server move): {old} -> {new}");
        }
        true
    }

    /// Drain `failed_server_changes` rows for this root whose backoff window
    /// has passed and re-attempt the apply. Unlike the original design
    /// (replaying the serialized feed entry the row failed with), each due
    /// row's *current* server state is re-fetched through the batched stat
    /// endpoint before anything is applied — ADR-0062: a stale snapshot
    /// applied minutes late could resurrect a path the server had since
    /// deleted, or overwrite a later server-side change with a frozen one.
    /// Paths are batched into blocks of [`RETRY_STAT_BATCH_SIZE`] so a
    /// root-wide outage that queues thousands of rows costs a handful of
    /// requests, not one per row. Successful entries are removed; failed
    /// entries get bumped (attempt_count + new next_retry_at); a row whose
    /// path the server has no record of at all is dropped outright — see
    /// [`decide_retry_outcome`].
    async fn retry_failed_server_changes(&self, root: &SyncRootEntry) -> Result<()> {
        let now = chrono::Utc::now().timestamp();
        let due = self.db.list_due_failed_server_changes(now)?;
        let due: Vec<_> = due.into_iter().filter(|r| r.sync_root_id == root.id).collect();
        if due.is_empty() {
            return Ok(());
        }
        info!("retrying {} failed server change(s) for '{}'", due.len(), root.name);

        for chunk in due.chunks(RETRY_STAT_BATCH_SIZE) {
            let paths: Vec<String> = chunk.iter().map(|row| row.server_path.clone()).collect();
            let stats = match self.api
                .call_client(|c| {
                    let paths = &paths;
                    async move { c.read().await.stat_files(&root.server_root_id, root.is_mount(), paths).await }
                })
                .await
            {
                Ok(s) => s,
                Err(e) => {
                    // Best-effort: leave this chunk's rows due, they are
                    // retried on the next cycle instead of losing the sweep
                    // entirely over one failed stat call.
                    warn!("stat sweep failed for '{}' ({} path(s)): {e:#}", root.name, paths.len());
                    continue;
                }
            };
            let by_path: std::collections::HashMap<&str, &crate::api::FileStatEntry> =
                stats.iter().map(|s| (s.path.as_str(), s)).collect();

            for row in chunk {
                let Some(stat) = by_path.get(row.server_path.as_str()) else {
                    // The server always answers one entry per requested
                    // path; a missing one would be a contract break. Drop
                    // rather than spin retrying something the server never
                    // acknowledges asking about.
                    warn!("stat sweep: no result for '{}' — dropping retry row", row.server_path);
                    let _ = self.db.delete_failed_server_change(row.id);
                    continue;
                };
                match decide_retry_outcome(stat) {
                    RetryOutcome::Drop => {
                        info!("retry dropped for '{}' — server has no record of it", row.server_path);
                        let _ = self.db.delete_failed_server_change(row.id);
                    }
                    RetryOutcome::Apply(entry) => match self.apply_server_change(root, &entry, None).await {
                        Ok(()) => {
                            info!("retry succeeded for '{}'", entry.path);
                            if !entry.is_deleted {
                                let _ = self.db.set_server_file_id(&root.id, &entry.path, &entry.id);
                            }
                            let _ = self.db.delete_failed_server_change(row.id);
                        }
                        // Not an attempt: the row stays due.
                        Err(e) if e.is::<PageOutdated>() => {}
                        Err(e) => {
                            let next_attempt = row.attempt_count + 1;
                            let next_retry = compute_next_retry(now, next_attempt);
                            let next_retry_val = next_retry.unwrap_or(i64::MAX); // MAX = manual-only
                            let _ = self.db.bump_failed_server_change(
                                row.id, &format!("{e:#}"), next_retry_val,
                            );
                            warn!("retry failed for '{}': {e:#} (next attempt {})",
                                entry.path,
                                next_retry.map_or("manual".to_string(), |t| (t - now).to_string() + "s"),
                            );
                        }
                    },
                }
            }
        }
        Ok(())
    }

    async fn apply_server_change(
        &self,
        root: &SyncRootEntry,
        entry: &crate::api::ServerFileEntry,
        // `None` for an answer of the stat endpoint rather than the feed.
        taken: Option<&Taken>,
    ) -> Result<()> {
        let base = Path::new(&root.local_path);

        // Canonicalise first: every later DB lookup, join and decision works
        // on the canonical spelling, and the root/empty path is refused for
        // every kind of entry (a tombstone for `/` would otherwise address the
        // whole sync folder).
        let Some(canon) = canonicalize_server_path(&entry.path) else {
            warn!("skipping change with empty or root path");
            return Ok(());
        };
        let canon_entry;
        let entry = if canon == entry.path {
            entry
        } else {
            canon_entry = crate::api::ServerFileEntry { path: canon, ..entry.clone() };
            &canon_entry
        };

        // Validate before touching the filesystem. Blocking issues (illegal
        // characters, reserved Windows names, case-collision) skip the file —
        // tombstones included, so deletes cannot reach names that downloads
        // are refused; a non-blocking length warning still falls through and
        // is synced — it may succeed with the Windows Long Path option
        // enabled. Stays an early guard in the executor (not part of
        // `decide_server_change`) so a blocked entry never reaches the
        // fallible local hash below — see reconcile_decide.rs module docs.
        {
            // Read live so a manual registry change is picked up without restart.
            let long_paths = crate::long_paths::enabled();
            if let Some(issue) = check_server_path(base, &entry.path, long_paths) {
                warn!(
                    "path warning '{}': {} (blocking={})",
                    entry.path, issue.code(), issue.blocking(),
                );
                // Tombstones have no file to warn the user about.
                if !entry.is_deleted {
                    self.app.emit("sync:path_warning", serde_json::json!({
                        "root_id":  root.id,
                        "path":     entry.path,
                        "code":     issue.code(),
                        "params":   issue.params(),
                        "blocking": issue.blocking(),
                    })).ok();
                }
                if issue.blocking() {
                    return Ok(());
                }
            }
        }

        // Nothing is written or removed through a link, and what rows there are
        // behind one are let go (ADR-0105). Done with, not a failure.
        if skip_linked_rel(&self.db, &SystemFs, &root.id, base, &entry.path)? {
            return Ok(());
        }

        // A name a swap parks a file under for a moment (ADR-0101). Whoever
        // swapped moves it on; it never becomes a local file.
        if !entry.is_deleted && moves::is_parked(&entry.path) {
            return Ok(());
        }
        if !entry.is_deleted {
            self.db.unstage_incoming_delete(&root.id, &entry.path, false)?;
        }

        if takes_over_nfc_file(&self.db, &root.id, base, &entry.path)? {
            warn!(
                "server path '{}' skipped: it differs only in Unicode normalisation from a \
                 synced file",
                entry.path,
            );
            return Ok(());
        }
        let local_path = resolve_row_path(&self.db, &root.id, base, &entry.path)?;
        // Nothing from the server goes over a file the client has not judged.
        if !entry.is_deleted && !entry.is_dir && local_path.is_file() {
            let (db, root_blk, path, rel) = (self.db.clone(), root.clone(), local_path.clone(), entry.path.clone());
            let free = moves::blocking(move || may_apply_over(&db, &SystemFs, &root_blk, &path, &rel)).await?;
            anyhow::ensure!(free, "a local change at this path is not settled yet");
        }

        // An open conflict is the user's to resolve: skip the normal download /
        // "already in sync" handling, which would otherwise re-mark the row
        // 'synced' and orphan its .conflict copy. Tombstones still fall through
        // so a server-side delete can clean up.
        if !entry.is_deleted {
            if let Ok(Some(f)) = self.db.get_file(&root.id, &entry.path) {
                if f.sync_status == SyncStatus::Conflict {
                    return Ok(());
                }
            }
        } else {
            return apply_tombstone(&self.db, &root.id, entry, taken);
        }

        // Nothing new on the server: an edit waiting here is no conflict.
        if !(root.is_mount() && root.read_only)
            && take_unchanged_content(&self.db, &SystemFs, &root.id, entry, &local_path)?
        {
            return Ok(());
        }

        // Gather the facts the pure decision needs. `hash_file` only runs
        // when a local file actually exists (same gating as the original
        // inline checks), and its result feeds `is_locally_modified` so the
        // Modified/None call is based on the file's *current* bytes rather
        // than a `sync_status` flag that `reconcile_local` may not have
        // caught up on yet within this same cycle — see that function's doc
        // comment for the race it closes.
        // A dehydrated placeholder is a file on disk with no local bytes
        // behind it. Hashing one recalls the entire file over the network —
        // and mid-update it cannot even succeed: the hydration callback
        // refuses when the placeholder's recorded version no longer matches
        // what the server answers (cloud_files/windows/connect.rs), so the
        // read fails and takes this whole apply with it. Its DB row already
        // records the server hash the placeholder stands for, which is
        // exactly what the comparison below needs.
        let is_placeholder_only = !entry.is_deleted
            && !entry.is_dir
            && local_path.exists()
            && cloud_files::is_dehydrated(&local_path);

        // Echo of our own upload (ADR-0091): the row is already synced at this
        // exact version and hash and the file on disk is untouched since, so
        // there is nothing to compare and no reason to read the file again.
        if !entry.is_deleted && !entry.is_dir {
            if let Ok(Some(row)) = self.db.get_file(&root.id, &entry.path) {
                if let LocalPresence::Present { size, mtime } = probe_local(&local_path) {
                    if is_own_echo(&row, entry, size, mtime) {
                        return Ok(());
                    }
                }
            }
        }

        // What is judged here; nothing is written once it is something else.
        let seen = seen_file(&SystemFs, &local_path);
        let local_hash = if !entry.is_deleted && !entry.is_dir && local_path.exists()
            && !is_placeholder_only
        {
            Some(hash_file(&local_path)?)
        } else {
            None
        };
        let local_change = if entry.is_deleted || !entry.is_dir {
            self.is_locally_modified(root, &entry.path, local_hash.as_deref())?
        } else {
            LocalChange::None
        };
        let content_matches = match (&entry.content_hash, &local_hash) {
            (Some(server_hex), Some(h)) => hex::encode(h) == *server_hex,
            // No local bytes to compare — the row's recorded server hash
            // stands in for them.
            (Some(server_hex), None) if is_placeholder_only => self.db
                .get_file(&root.id, &entry.path)
                .ok()
                .flatten()
                .and_then(|f| f.server_hash)
                .is_some_and(|h| hex::encode(h) == *server_hex),
            _ => false,
        };

        let state = LocalState {
            local_change,
            content_matches,
            is_readonly_mount: root.is_mount() && root.read_only,
        };
        if !entry.is_deleted {
            let (db, root_blk, path, rel) = (self.db.clone(), root.clone(), local_path.clone(), entry.path.clone());
            moves::blocking(move || before_write(&db, &SystemFs, &root_blk, &path, &rel)).await?;
        }

        match decide_server_change(entry, &state) {
            // Tombstones returned above (`apply_tombstone`).
            ServerChangeAction::KeepLocalOverDelete
            | ServerChangeAction::ForgetDeletedRow
            | ServerChangeAction::RemoveLocal => Ok(()),
            ServerChangeAction::CreateLocalDir => write_gated(
                &self.db, &SystemFs, root, &local_path, &entry.path,
                || apply_server_dir_entry(&self.db, root, entry),
            ),
            ServerChangeAction::Conflict => {
                // Covers both sub-cases the original code logged separately
                // (local modified vs. local deleted while the server moved
                // on) — the resulting action is identical either way.
                if state.local_change == LocalChange::Deleted {
                    warn!("conflict: local deleted '{}' but server has update — re-downloading", entry.path);
                }
                self.handle_conflict(root, entry, &local_path).await
            }
            ServerChangeAction::DiscardReadonlyEdit => {
                // Read-only mount: the recipient has no write right, so there
                // is no conflict to resolve — the server wins and the local
                // edit is discarded. Warn the user (their change is lost) and
                // fall through to the download below. ADR-0011.
                warn!("read-only mount '{}': discarding local edit of '{}' — server version wins",
                    root.name, entry.path);
                self.app.emit("sync_readonly_discard", serde_json::json!({
                    "root_id": root.id,
                    "path":    entry.path,
                })).ok();
                self.os_notify(
                    "PrivaSync — Änderung verworfen",
                    &format!(
                        "'{}' ist schreibgeschützt — deine lokale Änderung wurde verworfen, der Serverstand wird geladen.",
                        entry.path,
                    ),
                );
                // A file without a row was never uploaded (an excluded one,
                // say): there is no other copy of it.
                if let Some(copy) = save_unknown_file(&self.db, &SystemFs, &root.id, &entry.path, &local_path)? {
                    warn!("'{}' was never uploaded, kept as '{}'", entry.path, copy.display());
                }
                self.download_server_entry(root, entry, &local_path, &seen).await
            }
            ServerChangeAction::AlreadyInSync => {
                // Already in sync — just make sure the DB reflects it. The
                // version too: another file may hold the same bytes at this
                // path, and hydration pins to it.
                if let Some(version) = entry.server_version {
                    let _ = self.db.set_server_version(&root.id, &entry.path, version);
                }
                if let Some(hash) = &local_hash {
                    let mtime = local_path.metadata()
                        .and_then(|m| m.modified())
                        .unwrap_or(UNIX_EPOCH)
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs() as i64;
                    let size = local_path.metadata().map(|m| m.len() as i64).unwrap_or(entry.size);
                    let _ = self.db.upsert_file(
                        &root.id, &entry.path,
                        size, mtime, hash,
                        SyncStatus::Synced, Some(hash),
                    );
                }
                Ok(())
            }
            ServerChangeAction::Download => self.download_server_entry(root, entry, &local_path, &seen).await,
        }
    }

    /// Deliver the server's current bytes for `entry` onto `local_path` — the
    /// shared tail of both the plain-download and discard-readonly-edit
    /// branches (they only differ in what happens *before* this runs).
    async fn download_server_entry(
        &self,
        root: &SyncRootEntry,
        entry: &crate::api::ServerFileEntry,
        local_path: &Path,
        seen: &Option<Stamp>,
    ) -> Result<()> {
        // On Windows (CF API): always create a placeholder first so the file
        // appears in File Explorer immediately, even before it is downloaded.
        // The Status column will show the cloud icon straight away.
        //
        // For eager mode: immediately hydrate the placeholder by calling
        // CfHydratePlaceholder in a blocking thread.  This triggers our
        // FETCH_DATA callback which downloads the file and updates the DB.
        //
        // For on-demand mode: leave the placeholder dehydrated.  Windows will
        // call FETCH_DATA the first time the user opens the file.
        //
        // On non-Windows — and on a volume root, which Windows refuses to
        // register as a sync root (ADR-0057) — download the full file directly.
        if cloud_files::placeholders_available_for(Path::new(&root.local_path)) {
            let mtime = chrono::DateTime::parse_from_rfc3339(entry.mtime.as_str())
                .map(|dt| dt.timestamp())
                .unwrap_or(0);

            // Checked and written under one gate: no local move comes up
            // between the two.
            let outcome = write_gated(&self.db, &SystemFs, root, local_path, &entry.path, || {
                if !local_path.exists() && self.db.get_file(&root.id, &entry.path)?.is_some() {
                    info!("placeholder created again for '{}'", entry.path);
                }
                ensure_unchanged(&SystemFs, local_path, seen)?;
                let outcome = cloud_files::ensure_placeholder(
                    local_path,
                    &PlaceholderInfo {
                        relative_path: &entry.path,
                        size:          entry.size,
                        mtime,
                    },
                )?;
                if outcome == cloud_files::PlaceholderOutcome::NeedsFullDownload {
                    return Ok(outcome);
                }

                // Record the server-side state in the DB immediately. The
                // placeholder represents "in sync with server" semantically — the
                // bytes-on-disk part is just a hydration detail. Without this row
                // a future reconcile_local could see "file on disk, no DB record"
                // and stage the placeholder for upload (it would skip via
                // is_dehydrated, but better to set the truth explicitly).
                // The version travels with the row: each Cloud-Filter hydration is
                // its own request, and without a version on the placeholder there
                // is nothing to notice a server-side rewrite against.
                let server_hash = hex::decode(entry.content_hash.as_deref().unwrap_or(""))
                    .unwrap_or_default();
                self.db.upsert_synced_with_version(
                    &root.id, &entry.path,
                    entry.size, mtime, &server_hash,
                    entry.server_version.unwrap_or(-1),
                )?;
                refresh_identity(&self.db, &root.id, &entry.path, local_path);
                Ok(outcome)
            })?;

            // A pinned file may not have its bytes dropped, so no placeholder
            // can stand in for the server's new content — write it out for
            // real. `download_file` records the row and the transfer itself,
            // so this branch is done once it returns.
            // Per-file and cheap, but the only place that records whether an
            // entry was newly created or re-pointed at a newer server version
            // — which is exactly what a "my file is stale" report needs.
            debug!("placeholder for '{}': {outcome:?}", entry.path);

            if outcome == cloud_files::PlaceholderOutcome::NeedsFullDownload {
                let ep = entry.path.clone();
                let lp = local_path.to_path_buf();
                with_retry(&ep, || self.download_file(root, &ep, &lp, ExpectedContent::from_entry(entry), seen)).await?;
                return Ok(());
            }

            // Count the placeholder as the delivered download. This is the
            // *only* pull path on Windows, so without it the per-cycle
            // summary sees no `Downloaded` records at all and a pure pull
            // cycle can never read "heruntergeladen" — the toast then
            // reports whatever uploads happened to share the cycle.
            // On-demand mode included: the file is what the user sees
            // arrive, and hydration is a byte-fetch detail behind it.
            self.record_transfer(TransferOp::Downloaded, &entry.path, &root.name);

            if root.download_mode == "eager" {
                // Fire-and-forget background hydration. The user sees the
                // placeholder appear in Explorer immediately (with the cloud
                // icon), then it transitions to ✓ once the bytes have been
                // downloaded. Hydrations are bounded by `hydrate_sem` so we
                // don't saturate the network on a fresh add of a large root.
                let lp           = local_path.to_path_buf();
                let path_for_log = entry.path.clone();
                let sem          = self.hydrate_sem.clone();
                let dirty        = self.dirty_dirs.clone();
                let dirty_root   = root.id.clone();
                let db           = self.db.clone();
                tokio::spawn(async move {
                    let _permit = match sem.acquire_owned().await {
                        Ok(p)  => p,
                        Err(_) => return,    // semaphore closed (shutdown)
                    };
                    let lp2 = lp.clone();
                    let res = tokio::task::spawn_blocking(move || cloud_files::hydrate_file(&lp2))
                        .await;
                    match res {
                        Ok(Ok(()))   => {
                            let _ = moves::mark_synced(&db, &SystemFs, &dirty_root, &lp, &path_for_log);
                            // This lands after the cycle that spawned it may
                            // already have settled; the next cycle picks the
                            // parent chain up.
                            record_dirty_dirs(&dirty, &dirty_root, &path_for_log, false);
                        }
                        Ok(Err(e))   => warn!("eager hydrate failed for '{}': {e:#}", path_for_log),
                        Err(e)       => warn!("eager hydrate task panicked for '{}': {e:#}", path_for_log),
                    }
                });
            }
        } else {
            let ep = entry.path.clone();
            let lp = local_path.to_path_buf();
            with_retry(&ep, || self.download_file(root, &ep, &lp, ExpectedContent::from_entry(entry), seen)).await?;
        }
        Ok(())
    }

    async fn download_file(
        &self,
        root: &SyncRootEntry,
        server_path: &str,
        local_path: &Path,
        expected: ExpectedContent<'_>,
        seen: &Option<Stamp>,
    ) -> Result<()> {
        // A snapshot rather than the locked client: the transfer can run for
        // minutes, and nothing else should have to wait behind it for the API
        // lock.
        let staged = self.api
            .call(|snap| async move {
                stage_download(&snap, &root.server_root_id, server_path, root.is_mount(), local_path, expected).await
            })
            .await?;

        // The staged file already carries its own hash — the download wrote
        // the bytes and hashed them in the same pass. Publishing it is the
        // rename, which stays atomic exactly as before.
        let (hash, size) = (staged.hash.clone(), staged.size);
        // A move may have come up during the transfer.
        write_gated(&self.db, &SystemFs, root, local_path, server_path, move || {
            ensure_unchanged(&SystemFs, local_path, seen)?;
            staged.publish(local_path)?;

            let mtime = local_path.metadata()?
                .modified()
                .unwrap_or(UNIX_EPOCH)
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs() as i64;

            self.db.upsert_file(
                &root.id, server_path,
                size, mtime, &hash,
                SyncStatus::Synced, Some(&hash),
            )?;
            // The download replaced the file, and with it its identity.
            refresh_identity(&self.db, &root.id, server_path, local_path);
            Ok(())
        })?;

        self.record_transfer(TransferOp::Downloaded, server_path, &root.name);
        info!("downloaded: {server_path}");
        Ok(())
    }

    async fn handle_conflict(
        &self,
        root: &SyncRootEntry,
        server_entry: &crate::api::ServerFileEntry,
        local_path: &Path,
    ) -> Result<()> {
        let winner = self.api
            .call(|snap| async move {
                stage_download(&snap, &root.server_root_id, &server_entry.path, root.is_mount(), local_path, ExpectedContent::from_entry(server_entry)).await
            })
            .await?;

        let conflict_path = write_gated(&self.db, &SystemFs, root, local_path, &server_entry.path, || {
            materialise_conflict(
                &self.db, &root.id, &server_entry.path, local_path, winner, None,
                |hash, size| {
                    let mtime = local_path.metadata()
                        .and_then(|m| m.modified())
                        .unwrap_or(UNIX_EPOCH)
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs() as i64;
                    self.db.upsert_file(
                        &root.id, &server_entry.path,
                        size, mtime, hash,
                        SyncStatus::Synced, Some(hash),
                    )?;
                    refresh_identity(&self.db, &root.id, &server_entry.path, local_path);
                    self.record_transfer(TransferOp::Downloaded, &server_entry.path, &root.name);
                    Ok(())
                },
                |payload| { self.app.emit("sync_conflict", payload).ok(); },
            )
        })?;

        warn!("conflict resolved for '{}' — local copy saved as '{}'",
            server_entry.path,
            conflict_path.display()
        );

        Ok(())
    }
}

/// Whether the pull goes on to apply a page. Not once applying this one has
/// found a local move the server has not heard of: the rows are ahead of the
/// server by it, and rename detection would take the difference for a rename on
/// the server, undoing the move locally. The cursor keeps the rest for later.
pub(super) fn another_page(db: &crate::db::LocalDb, root_id: &str) -> bool {
    !moves::has_remote_work(db, root_id)
}

/// The stamp of the bytes at `path`; `None` when there are none.
pub(super) fn seen_file(fs: &dyn LocalFs, path: &Path) -> Option<Stamp> {
    (path.is_file() && !fs.is_dehydrated(path)).then(|| fs.stamp(path).ok()).flatten()
}

/// Server content goes only over what was judged: a download takes long, and
/// the user writes meanwhile. The change is applied again later.
pub(super) fn ensure_unchanged(fs: &dyn LocalFs, path: &Path, seen: &Option<Stamp>) -> Result<()> {
    anyhow::ensure!(seen_file(fs, path) == *seen, "'{}' has been written to meanwhile", path.display());
    Ok(())
}

/// Whether a live entry may be applied to the file at `path`. Not while
/// [`moves::settle_occupant`] holds it, nor when looking at it found a move the
/// server has not heard of: the entry describes the state before that move, and
/// the rows have gone on.
pub(super) fn may_apply_over(
    db: &crate::db::LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, path: &Path, rel: &str,
) -> Result<bool> {
    Ok(moves::settle_occupant(db, fs, root, path, rel)? && !moves::has_remote_work(db, &root.id))
}

/// The rows are ahead of the page being applied: nothing more of it is taken,
/// and the cursor stays.
#[derive(Debug)]
pub(super) struct PageOutdated;

impl std::fmt::Display for PageOutdated {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a local move came up while the page was being applied")
    }
}

impl std::error::Error for PageOutdated {}

/// The last look before a live entry creates or replaces something at `path`.
/// The watcher may have noticed a move since the page was fetched, or not yet:
/// either way a placeholder there would be a second copy of a file that only
/// moved, and its row would take the new one's identity.
pub(super) fn before_write(
    db: &crate::db::LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, path: &Path, rel: &str,
) -> Result<()> {
    if !root.read_only && !another_page(db, &root.id) {
        return Err(PageOutdated.into());
    }
    if !root.read_only && moves::moved_on(db, fs, root, path, rel)? {
        // As the watcher would: the next cycle finds where it went.
        if db.get_file(&root.id, rel)?.is_some_and(|r| r.sync_status == SyncStatus::Synced) {
            db.mark_disappeared(&root.id, rel)?;
        }
        anyhow::bail!("the file of this path has just been moved");
    }
    Ok(())
}

/// [`before_write`] and `write` under one gate: no local move comes up between
/// the check and what relies on it.
pub(super) fn write_gated<T>(
    db: &crate::db::LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, path: &Path, rel: &str,
    write: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let _gate = db.gate();
    before_write(db, fs, root, path, rel)?;
    write()
}

/// Whether [`mirror_server_rename`] would leave this rename alone because it
/// would hand a row's identity to another file.
pub(super) fn refuses_rename(
    db: &crate::db::LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, old: &str, new: &str,
) -> bool {
    let base = Path::new(&root.local_path);
    let abs = |rel: &str| resolve_row_path(db, &root.id, base, rel);
    match (abs(old), abs(new)) {
        (Ok(old_abs), Ok(new_abs)) => {
            moves::takes_another_file(db, fs, root, old, &old_abs, &new_abs).unwrap_or(true)
        }
        _ => false,
    }
}

/// A live entry whose content is the one the row already has from the server
/// reports no change of content: typically the echo of this client's own move,
/// which only raised the version. Judging it against local bytes would turn an
/// edit not yet uploaded into a conflict with ourselves, and re-download a file
/// whose deletion is still on its way. Take over the version, so the pending
/// upload or delete sends the right `If-Match`, and leave the rest alone.
pub(super) fn take_unchanged_content(
    db: &crate::db::LocalDb,
    fs: &dyn LocalFs,
    root_id: &str,
    entry: &crate::api::ServerFileEntry,
    local_path: &Path,
) -> Result<bool> {
    if entry.is_deleted || entry.is_dir {
        return Ok(false);
    }
    let Some(row) = db.get_file(root_id, &entry.path)? else { return Ok(false) };
    let unchanged = !row.is_dir
        && row.server_hash.as_deref().is_some_and(|h| entry.content_hash.as_deref() == Some(hex::encode(h).as_str()));
    if !unchanged {
        return Ok(false);
    }
    if let Some(version) = entry.server_version {
        db.set_server_version(root_id, &entry.path, version)?;
    }
    // An edit nobody has staged yet must not stay `synced`.
    if row.sync_status == SyncStatus::Synced && local_path.is_file() && !fs.is_dehydrated(local_path) {
        let meta = local_path.metadata()?;
        let mtime = meta.modified()?.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
        if meta.len() as i64 != row.size || mtime != row.mtime {
            db.set_status(root_id, &entry.path, SyncStatus::Pending)?;
        }
    }
    Ok(true)
}

/// Copy the file at `local_path` aside before the server's content goes over
/// it, when no row knows of it: nobody else has those bytes.
pub(super) fn save_unknown_file(
    db: &LocalDb, fs: &dyn LocalFs, root_id: &str, rel: &str, local_path: &Path,
) -> Result<Option<std::path::PathBuf>> {
    if db.get_file(root_id, rel)?.is_some() || !local_path.is_file() || fs.is_dehydrated(local_path) {
        return Ok(None);
    }
    let copy = make_conflict_path(local_path);
    std::fs::copy(local_path, &copy)?;
    Ok(Some(copy))
}

/// Stage a server tombstone for the inbound bulk-delete guard. Only a path
/// with a tracked DB row is staged; a path without one is left completely
/// alone (no disk access at all): an untracked file may be a new local file
/// that was not uploaded yet, and a tombstone must never remove it - nor
/// anything recursively. Returns whether a row was staged.
fn stage_tombstone(db: &crate::db::LocalDb, root_id: &str, path: &str) -> Result<bool> {
    if db.get_file(root_id, path)?.is_none() {
        return Ok(false);
    }
    if let Err(e) = db.mark_pending_incoming_delete(root_id, path) {
        warn!("failed to stage incoming delete for '{path}': {e:#}");
    }
    Ok(true)
}

/// Stage what a tombstone removes. The path alone does not say which file is
/// meant: a move leaves a tombstone with a new id at the old path, and the row
/// there may by now stand for another file. Nothing is removed here; before the
/// flush every staged path is checked against the server again.
pub(super) fn apply_tombstone(
    db: &crate::db::LocalDb, root_id: &str, entry: &crate::api::ServerFileEntry,
    taken: Option<&Taken>,
) -> Result<()> {
    let Some(row) = db.get_file(root_id, &entry.path)? else { return Ok(()) };
    let own = db.server_file_id(root_id, &entry.path)?.as_deref() == Some(entry.id.as_str());
    match taken {
        Some(taken) if taken.after(&entry.path, entry.seq) => return Ok(()),
        // A stat answer is no evidence that the path is empty: an older server
        // may pick a tombstone beside the live row. Only the row's own file.
        None if !own => return Ok(()),
        _ => {}
    }
    // Our own move onto this path, not yet sent: the tombstone is older.
    if moves::is_held(&moves::held_paths(db, root_id)?, &entry.path) {
        return Ok(());
    }
    // Local changes (a new file under a vacated name, an edit, a move or
    // deletion still being judged) only give way to their own file's deletion.
    let settled = matches!(row.sync_status, SyncStatus::Synced | SyncStatus::PendingIncomingDelete);
    if !settled && !own {
        return Ok(());
    }
    if row.sync_status == SyncStatus::PendingDelete {
        // Both sides deleted: nothing to do on disk.
        db.delete_file_record(root_id, &entry.path)?;
        return Ok(());
    }
    // Likewise inside a folder whose deletion is ours and not yet answered:
    // the echo of a request whose answer got lost (ADR-0109).
    if gone_with_own_folder(db, root_id, &entry.path)? {
        db.delete_file_record(root_id, &entry.path)?;
        return Ok(());
    }
    stage_tombstone(db, root_id, &entry.path)?;
    Ok(())
}

/// Whether nothing stands at `path` here and a folder above it is queued for
/// deletion on the server, or failed at it.
fn gone_with_own_folder(db: &crate::db::LocalDb, root_id: &str, path: &str) -> Result<bool> {
    let Some(root) = db.get_sync_root(root_id)? else { return Ok(false) };
    let mut above = path;
    while let Some((parent, _)) = above.rsplit_once('/').filter(|(p, _)| !p.is_empty()) {
        above = parent;
        let queued = db.get_file(root_id, parent)?.is_some_and(|r| {
            r.is_dir && matches!(r.sync_status, SyncStatus::PendingDelete | SyncStatus::PendingFailed)
        });
        if queued {
            let at = resolve_row_path(db, root_id, Path::new(&root.local_path), path)?;
            return Ok(matches!(at.try_exists(), Ok(false)));
        }
    }
    Ok(false)
}

/// Whether the rename pass already dealt with a feed entry: the tombstone at a
/// vacated path, or the live entry at the new one.
pub(super) fn settled_by_rename(
    db:      &crate::db::LocalDb,
    root_id: &str,
    plan:    &RenamePlan,
    entry:   &crate::api::ServerFileEntry,
) -> bool {
    if entry.is_deleted {
        return plan.consumed_old.contains(&entry.path);
    }
    if !plan.rename_targets.contains(&entry.path) {
        return false;
    }
    let _ = db.set_server_file_id(root_id, &entry.path, &entry.id);
    settle_rename_target(db, root_id, entry)
}

/// The cursor is past these events: what of them were this client's own moves
/// coming back is accounted for. Not before, or a page taken again would apply
/// them as someone else's and move a folder that carries the old name now.
pub(super) fn settle_move_echoes(db: &crate::db::LocalDb, root_id: &str, events: &[crate::api::PrefixMoveEvent]) {
    for event in events {
        if let Err(e) = db.take_move_echo(root_id, &event.old_prefix, &event.new_prefix) {
            warn!("cannot forget the echo of '{}': {e:#}", event.old_prefix);
        }
    }
}

/// How often the rename at `i` already came up in this page: each occurrence
/// accounts for one echo, any further one is someone else's.
pub(super) fn earlier_in_page(renames: &[(String, String)], i: usize) -> usize {
    renames[..i].iter().filter(|r| **r == renames[i]).count()
}

/// Mirror one server-announced rename onto disk and rows. Returns the paths
/// when it was applied.
///
/// `prefix_move`: a directory-move event (ADR-0065). The server raised the
/// version of every row it rewrote, and none of them shows up in the feed, so
/// the rows are raised here; hydration pins to that version.
#[allow(clippy::too_many_arguments)]
pub(super) fn mirror_server_rename(
    db:          &crate::db::LocalDb,
    fs:          &dyn LocalFs,
    root:        &SyncRootEntry,
    matcher:     &IgnoreMatcher,
    (old, new):  (&str, &str),
    earlier:     usize,
    prefix_move: bool,
    long_paths:  bool,
    before:      impl FnOnce(&str),
) -> Option<(String, String)> {
    let mut marks = Vec::new();
    let applied = mirror_gated(
        db, fs, root, matcher, (old, new), earlier, prefix_move, long_paths, before, &mut marks,
    );
    moves::mark_all(db, fs, &root.id, marks);
    applied
}

/// [`mirror_server_rename`] up to the in-sync marks, which wait for the gate to
/// be free: a renamed file has lost its mark, and is read before it gets it back.
#[allow(clippy::too_many_arguments)]
fn mirror_gated(
    db:          &crate::db::LocalDb,
    fs:          &dyn LocalFs,
    root:        &SyncRootEntry,
    matcher:     &IgnoreMatcher,
    (old, new):  (&str, &str),
    earlier:     usize,
    prefix_move: bool,
    long_paths:  bool,
    before:      impl FnOnce(&str),
    marks:       &mut Vec<(std::path::PathBuf, String)>,
) -> Option<(String, String)> {
    // Checked and renamed under one gate: the watcher runs alongside.
    let _gate = db.gate();
    if !root.read_only && !another_page(db, &root.id) {
        return None;
    }
    // Our own move coming back: already mirrored and versions raised. A new
    // folder may carry the old name by now, and applying the move again would
    // take it along (ADR-0101).
    if earlier < db.move_echoes(&root.id, old, new).unwrap_or(0) {
        return None;
    }
    let Some((old, new)) = vet_rename(db, root, matcher, old, new, long_paths) else {
        warn!("rename skipped: untracked, ignored or unsafe path");
        return None;
    };
    let base = Path::new(&root.local_path);
    let (old_abs, new_abs) = match (
        resolve_row_path(db, &root.id, base, &old),
        resolve_row_path(db, &root.id, base, &new),
    ) {
        (Ok(old_abs), Ok(new_abs)) => (old_abs, new_abs),
        (Err(e), _) | (_, Err(e)) => {
            warn!("rename '{old}'->'{new}': cannot resolve: {e}");
            return None;
        }
    };

    if moves::takes_another_file(db, fs, root, &old, &old_abs, &new_abs).unwrap_or(true) {
        warn!("rename '{old}'->'{new}' not applied: another file stands there");
        return None;
    }
    before(&old);

    // A folder with a second, separate folder standing at its new name, as an
    // empty one does: its content goes in there, or nothing changes at all.
    if old_abs.is_dir() && new_abs.is_dir() {
        let own = db.get_file(&root.id, &old).ok().flatten().and_then(|r| r.file_identity);
        let at = |path: &Path| fs.identity(path).ok();
        // Not when the disk has moved already and `old` is a new folder.
        let moved = own.is_some() && (at(&new_abs) == own || at(&old_abs) != own);
        if !moved && at(&old_abs) != at(&new_abs) {
            if let Err(e) = merge_folders(db, &root.id, (&old, &old_abs), (&new, &new_abs)) {
                warn!("rename '{old}'->'{new}' not applied: {e:#}");
                return None;
            }
        }
    } else if old_abs.exists() && !new_abs.exists() {
        if let Some(parent) = new_abs.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                warn!("rename '{old}'->'{new}': mkdir parent failed: {e:#}");
                return None;
            }
        }
        if let Err(e) = std::fs::rename(&old_abs, &new_abs) {
            warn!("rename '{old}'->'{new}': fs move failed: {e:#}");
            return None;
        }
    }

    let entry = match db.record_pulled_move(&root.id, &old, &new) {
        Ok(entry) => entry,
        Err(e) => {
            warn!("rename '{old}'->'{new}': db update failed: {e:#}");
            return None;
        }
    };
    if prefix_move {
        if let Err(e) = db.bump_versions(&root.id, &new) {
            warn!("rename '{old}'->'{new}': versions not updated: {e:#}");
        }
    }
    // The placeholders moved along still store their old paths.
    let mut rows = db.list_rows_under(&root.id, &new).unwrap_or_default();
    rows.extend(db.get_file(&root.id, &new).ok().flatten());
    let mut complete = true;
    for row in rows {
        let repointed = resolve_row_path(db, &root.id, base, &row.path)
            .map_err(anyhow::Error::from)
            .and_then(|abs| {
                if !abs.try_exists()? {
                    return Ok(());
                }
                let in_sync = moves::may_mark_in_sync(fs, &row, &abs);
                fs.retarget_placeholder(&abs, &row.path, false)?;
                if in_sync && row.is_dir {
                    moves::mark_in_place(db, fs, &root.id, &abs, &row)?;
                } else if in_sync {
                    marks.push((abs, row.path.clone()));
                }
                Ok(())
            });
        if let Err(e) = repointed {
            warn!("cannot update the placeholder identity of '{}': {e:#}", row.path);
            complete = false;
        }
    }
    if complete {
        if let Err(e) = db.delete_move(entry) {
            warn!("rename '{old}'->'{new}': cannot close the journal entry: {e:#}");
        }
    }
    Some((old, new))
}

/// Move what is in `old_abs` into the folder `new_abs`, which holds nothing of
/// the same name but folders, and drop the rows of those folders.
fn merge_folders(
    db: &LocalDb, root_id: &str, (old, old_abs): (&str, &Path), (new, new_abs): (&str, &Path),
) -> Result<()> {
    let entries: Vec<_> = walkdir::WalkDir::new(old_abs)
        .min_depth(1)
        .into_iter()
        .collect::<std::result::Result<_, _>>()?;
    for entry in &entries {
        let target = new_abs.join(entry.path().strip_prefix(old_abs)?);
        anyhow::ensure!(
            !target.exists() || (entry.file_type().is_dir() && target.is_dir()),
            "'{}' is taken", target.display(),
        );
    }
    // The rows of the folders that are one from now on.
    let mut folders = vec![new.to_string()];
    for entry in entries.iter().filter(|e| e.file_type().is_dir()) {
        let rel = entry.path().strip_prefix(old_abs)?.to_string_lossy().replace('\\', "/");
        folders.push(format!("{new}/{rel}"));
    }
    let moved: Vec<String> = db.list_rows_under(root_id, old)?.into_iter().map(|r| r.path).collect();
    for entry in &entries {
        let target = new_abs.join(entry.path().strip_prefix(old_abs)?);
        // Gone already with the folder above it.
        if entry.path().exists() && !target.exists() {
            std::fs::rename(entry.path(), &target)?;
        }
    }
    for entry in entries.iter().rev().filter(|e| e.file_type().is_dir()) {
        if entry.path().exists() {
            std::fs::remove_dir(entry.path())?;
        }
    }
    std::fs::remove_dir(old_abs)?;
    for folder in folders {
        let twin = format!("{old}{}", &folder[new.len()..]);
        let known = folder == new || moved.contains(&twin);
        if known && db.get_file(root_id, &folder)?.is_some_and(|r| r.is_dir) {
            db.delete_file_record(root_id, &folder)?;
        }
    }
    Ok(())
}

/// The feed entry at the target of an id-detected rename: take over its version.
/// `false` when the content changed as well, so the entry needs the normal
/// download handling.
fn settle_rename_target(
    db: &crate::db::LocalDb, root_id: &str, entry: &crate::api::ServerFileEntry,
) -> bool {
    let Ok(Some(row)) = db.get_file(root_id, &entry.path) else { return true };
    let changed = !row.is_dir
        && matches!(
            (&row.server_hash, &entry.content_hash),
            (Some(have), Some(theirs)) if hex::encode(have) != *theirs
        );
    if changed {
        return false;
    }
    if let Some(version) = entry.server_version {
        if let Err(e) = db.set_server_version(root_id, &entry.path, version) {
            warn!("cannot record the version of '{}': {e:#}", entry.path);
        }
    }
    true
}

/// Decide whether a server-announced rename/move may touch the local disk.
/// Both ends are canonicalised and vetted like any feed path (root/empty and
/// platform-invalid names are refused), the source must be a tracked,
/// synchronised DB row (so an untracked or still-uploading local file can
/// never be relocated on the server's say-so), and neither end may be matched
/// by the ignore patterns. Returns the canonical `(old, new)` pair.
fn vet_rename(
    db:         &crate::db::LocalDb,
    root:       &SyncRootEntry,
    matcher:    &IgnoreMatcher,
    old:        &str,
    new:        &str,
    long_paths: bool,
) -> Option<(String, String)> {
    let base = Path::new(&root.local_path);
    let old = vet_server_path(base, old, long_paths)?;
    let new = vet_server_path(base, new, long_paths)?;
    if old == new || new.starts_with(&format!("{old}/")) {
        return None;
    }
    let row = db.get_file(&root.id, &old).ok().flatten()?;
    // `pending_incoming_delete` is the staged near side of a rename that the
    // tombstone arrived for first; `rename_file` clears it again.
    if !matches!(row.sync_status, SyncStatus::Synced | SyncStatus::PendingIncomingDelete) {
        return None;
    }
    if matcher.is_ignored_db_path(&old, row.is_dir) || matcher.is_ignored_db_path(&new, row.is_dir) {
        return None;
    }
    Some((old, new))
}

/// Given the current cursor and a freshly fetched page, compute the next
/// cursor and whether pagination should continue. Pure over its inputs so
/// the actual gap/duplicate-safety property (cursor only ever advances to
/// the last entry's own seq, pagination stops exactly when the server has
/// no more or sent nothing) is unit-testable without a live `SyncEngine` —
/// the executor methods around this remain a live-only surface per
/// ADR-0024, same as the rest of this module.
///
/// Takes the higher seq across `changes` and `moves` (ADR-0065): a directory
/// move can be the only thing in a page, and `changes` alone can no longer
/// be trusted to hold the page's true last seq.
fn next_pagination_step(cursor: i64, page: &crate::api::ChangesPage) -> (i64, bool) {
    let last_change = page.changes.last().map(|e| e.seq);
    let last_move = page.moves.last().map(|m| m.seq);
    let next_cursor = last_change.into_iter().chain(last_move).max().unwrap_or(cursor);
    let should_continue = (!page.changes.is_empty() || !page.moves.is_empty()) && page.next_cursor.is_some();
    (next_cursor, should_continue)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::sync_root;
    use crate::api::{ChangesPage, PrefixMoveEvent, ServerFileEntry};
    use crate::sync::local_fs::NoLocate;

    fn move_event(seq: i64) -> PrefixMoveEvent {
        PrefixMoveEvent { old_prefix: format!("/old{seq}"), new_prefix: format!("/new{seq}"), seq }
    }

    fn entry(seq: i64) -> ServerFileEntry {
        ServerFileEntry {
            id:             format!("f{seq}"),
            path:           format!("/f{seq}.txt"),
            size:           1,
            mtime:          "2026-01-01T00:00:00Z".to_string(),
            content_hash:   None,
            is_deleted:     false,
            updated_at:     "2026-01-01T00:00:00Z".to_string(),
            server_version: Some(1),
            is_dir:         false,
            seq,
        }
    }

    fn rename_fixture() -> (tempfile::TempDir, crate::db::LocalDb, SyncRootEntry) {
        let tmp = tempfile::tempdir().unwrap();
        let db = crate::db::LocalDb::open(tmp.path().join("db.sqlite")).unwrap();
        let root = SyncRootEntry {
            name:           "n".to_string(),
            server_root_id: "srv".to_string(),
            ..sync_root("r1", tmp.path().join("root"))
        };
        (tmp, db, root)
    }

    // Audit #19: a server-announced rename is only applied to tracked,
    // synchronised, non-ignored sources, and never from/to the root.
    #[test]
    fn a_server_folder_move_raises_the_moved_versions_once() {
        let (tmp, db, root) = rename_fixture();
        let fs = crate::sync::local_fs::FakeFs::new(tmp.path());
        let base = Path::new(&root.local_path);
        std::fs::create_dir_all(base.join("dir")).unwrap();
        std::fs::write(base.join("dir/a.bin"), "a").unwrap();
        db.upsert_dir("r1", "/dir", SyncStatus::Synced).unwrap();
        db.upsert_synced_with_version("r1", "/dir/a.bin", 1, 0, b"h", 3).unwrap();
        fs.placeholder(&base.join("dir/a.bin"), "/dir/a.bin", true);
        let matcher = IgnoreMatcher::from_patterns("");
        let apply = |old: &str, new: &str| {
            mirror_server_rename(&db, &fs, &root, &matcher, (old, new), 0, true, false, |_| {})
        };
        let version = |path: &str| db.get_file("r1", path).unwrap().unwrap().server_version;

        assert!(apply("/dir", "/new").is_some());
        assert_eq!(version("/new/a.bin"), 4);
        assert_eq!(fs.placeholder_path(&base.join("new/a.bin")).as_deref(), Some("/new/a.bin"));
        // The same page again after a crash.
        assert!(apply("/dir", "/new").is_none());
        assert_eq!(version("/new/a.bin"), 4);

        // Our own move coming back through the feed.
        db.record_move("r1", "/new", "/mine", true, true).unwrap();
        db.bump_versions("r1", "/mine").unwrap();
        db.finish_move(db.list_moves("r1").unwrap()[0].id).unwrap();
        assert!(apply("/new", "/mine").is_none());
        assert_eq!(version("/mine/a.bin"), 5);
    }

    #[test]
    fn a_refused_repointing_of_a_server_rename_stays_in_the_journal() {
        let (tmp, db, root) = rename_fixture();
        let fs = crate::sync::local_fs::FakeFs::new(tmp.path());
        let base = Path::new(&root.local_path);
        db.upsert_sync_root(
            &root.id, &root.name, &root.local_path,
            &root.server_root_id, &root.download_mode, root.read_only, &root.kind,
        ).unwrap();
        std::fs::create_dir_all(base).unwrap();
        std::fs::write(base.join("a.bin"), "a").unwrap();
        db.upsert_synced_with_version("r1", "/a.bin", 1, 0, b"h", 3).unwrap();
        fs.placeholder(&base.join("a.bin"), "/a.bin", true);
        fs.refuse.store(true, std::sync::atomic::Ordering::Relaxed);
        let matcher = IgnoreMatcher::from_patterns("");

        let pair = ("/a.bin", "/b.bin");
        assert!(mirror_server_rename(&db, &fs, &root, &matcher, pair, 0, false, false, |_| {}).is_some());

        let ops = db.list_moves("r1").unwrap();
        assert_eq!(ops.len(), 1);
        assert!(ops[0].remote_done, "nothing is owed to the server");
        assert!(!moves::has_remote_work(&db, "r1"));
        assert!(!db.take_move_echo("r1", "/a.bin", "/b.bin").unwrap(), "not our own move");
        let target = moves::hydration_target(&db, &root.server_root_id, "/a.bin", "", 0);
        assert_eq!(target.map(|t| t.0).as_deref(), Some("/b.bin"));

        fs.refuse.store(false, std::sync::atomic::Ordering::Relaxed);
        moves::retarget_finished(&db, &fs, &root).unwrap();
        assert_eq!(fs.placeholder_path(&base.join("b.bin")).as_deref(), Some("/b.bin"));
        assert!(db.list_moves("r1").unwrap().is_empty());

        // Through at once: nothing stays behind.
        let pair = ("/b.bin", "/c.bin");
        assert!(mirror_server_rename(&db, &fs, &root, &matcher, pair, 0, false, false, |_| {}).is_some());
        assert!(db.list_moves("r1").unwrap().is_empty());
    }

    #[test]
    fn an_id_detected_rename_takes_the_version_of_the_feed_entry() {
        let (_tmp, db, _root) = rename_fixture();
        db.upsert_synced_with_version("r1", "/new.bin", 1, 0, &[1, 2], 3).unwrap();
        let entry = |hash: &str| crate::api::ServerFileEntry {
            id: "f".into(), path: "/new.bin".into(), size: 1, mtime: String::new(),
            content_hash: Some(hash.into()), is_deleted: false, updated_at: String::new(),
            server_version: Some(7), is_dir: false, seq: 1,
        };
        let version = || db.get_file("r1", "/new.bin").unwrap().unwrap().server_version;

        // Edited as well: left to the download handling.
        assert!(!settle_rename_target(&db, "r1", &entry("0303")));
        assert_eq!(version(), 3);
        assert!(settle_rename_target(&db, "r1", &entry("0102")));
        assert_eq!(version(), 7);
    }

    #[test]
    fn vet_rename_only_allows_tracked_synced_non_ignored_paths() {
        let (_tmp, db, root) = rename_fixture();
        db.upsert_file("r1", "/tracked.txt", 1, 1, b"h", SyncStatus::Synced, Some(b"h")).unwrap();
        db.upsert_file("r1", "/queued.txt", 1, 1, b"h", SyncStatus::Pending, None).unwrap();
        db.upsert_file("r1", "/secret.bak", 1, 1, b"h", SyncStatus::Synced, Some(b"h")).unwrap();
        db.upsert_dir("r1", "/dir", SyncStatus::Synced).unwrap();
        db.upsert_dir("r1", "/secrets", SyncStatus::Synced).unwrap();
        let matcher = IgnoreMatcher::from_patterns("*.bak\nsecrets/\n");
        let vet = |old: &str, new: &str| vet_rename(&db, &root, &matcher, old, new, false);

        assert_eq!(vet("/tracked.txt", "/moved.txt"), Some(("/tracked.txt".into(), "/moved.txt".into())));
        assert_eq!(vet("//tracked.txt/", "/sub//moved.txt"), Some(("/tracked.txt".into(), "/sub/moved.txt".into())));
        assert_eq!(vet("/dir", "/dir2"), Some(("/dir".into(), "/dir2".into())));

        assert_eq!(vet("/untracked.txt", "/x"), None, "no DB row");
        assert_eq!(vet("/queued.txt", "/x"), None, "not synchronised yet");
        assert_eq!(vet("/secret.bak", "/pub.txt"), None, "ignored source");
        assert_eq!(vet("/secrets", "/pub"), None, "ignored source directory");
        assert_eq!(vet("/tracked.txt", "/x.bak"), None, "ignored target");
        assert_eq!(vet("/", "/x"), None, "root as source");
        assert_eq!(vet("", "/x"), None, "empty source");
        assert_eq!(vet("/tracked.txt", "/"), None, "root as target");
        assert_eq!(vet("/tracked.txt", ""), None, "empty target");
        assert_eq!(vet("/tracked.txt", "/tracked.txt"), None, "no-op");
        assert_eq!(vet("/dir", "/dir/inside"), None, "into itself");
        assert_eq!(vet("/tracked.txt", "/../escape"), None, "unsafe target");
    }

    // Audit #2: a tombstone without DB row deletes nothing locally - not a
    // file, not a directory, whatever the spelling of the path.
    #[test]
    fn the_echo_of_an_own_move_keeps_an_edit_pending_at_the_new_version() {
        let (tmp, db, _root) = rename_fixture();
        let file = tmp.path().join("new.bin");
        std::fs::write(&file, b"edited before the move echoed").unwrap();
        let hash = blake3::hash(b"old");
        db.upsert_synced_with_version("r1", "/new.bin", 3, 100, hash.as_bytes(), 0).unwrap();
        let echo = ServerFileEntry {
            path: "/new.bin".into(),
            content_hash: Some(hex::encode(hash.as_bytes())),
            server_version: Some(1),
            is_dir: false,
            is_deleted: false,
            ..entry(1)
        };
        let row = || db.get_file("r1", "/new.bin").unwrap().unwrap();
        // Staged by the watcher meanwhile or not, the row knows what the server has.
        db.upsert_file("r1", "/new.bin", 3, 100, b"new", SyncStatus::Pending, None).unwrap();
        db.set_status("r1", "/new.bin", SyncStatus::Synced).unwrap();

        // Still `synced`: the edit is queued here. No server_file_id needed.
        assert!(take_unchanged_content(&db, &NoLocate, "r1", &echo, &file).unwrap());
        assert_eq!((row().sync_status, row().server_version), (SyncStatus::Pending, 1));
        assert_eq!(db.list_pending_batch("r1", 10).unwrap()[0].server_version, 1, "If-Match");

        // A pending delete is neither lost nor turned into a download.
        std::fs::remove_file(&file).unwrap();
        db.set_status("r1", "/new.bin", SyncStatus::PendingDelete).unwrap();
        assert!(take_unchanged_content(&db, &NoLocate, "r1", &echo, &file).unwrap());
        assert_eq!(row().sync_status, SyncStatus::PendingDelete);

        // Other content on the server is judged as before.
        let other = ServerFileEntry { content_hash: Some("00".into()), ..echo };
        assert!(!take_unchanged_content(&db, &NoLocate, "r1", &other, &file).unwrap());
    }

    /// The page was being applied, the entry for "/zw.bin" not yet, when the
    /// file moved on to "/b.bin". No placeholder may be made at the old path,
    /// whether the watcher has reported the move by then or not.
    #[test]
    fn a_live_entry_does_not_bring_back_a_file_moved_since_the_page_began() {
        let (tmp, db, root) = rename_fixture();
        let fs = crate::sync::local_fs::FakeFs::new(tmp.path());
        let abs = |rel: &str| Path::new(&root.local_path).join(rel.trim_start_matches('/'));
        std::fs::create_dir_all(&root.local_path).unwrap();
        std::fs::write(abs("/zw.bin"), "content").unwrap();
        db.upsert_synced_with_version("r1", "/zw.bin", 7, 0, b"h", 3).unwrap();
        db.set_file_identity("r1", "/zw.bin", &fs.identity(&abs("/zw.bin")).unwrap()).unwrap();
        let gate = |rel: &str| before_write(&db, &fs, &root, &abs(rel), rel);
        assert!(gate("/zw.bin").is_ok());
        assert!(gate("/new.bin").is_ok(), "a file new on the server is still taken");

        // Not reported yet: only the file system knows.
        std::fs::rename(abs("/zw.bin"), abs("/b.bin")).unwrap();
        let refused = gate("/zw.bin").unwrap_err();
        assert!(!refused.is::<PageOutdated>());
        assert_eq!(db.get_file("r1", "/zw.bin").unwrap().unwrap().sync_status, SyncStatus::Disappeared);

        // Reported: the rows are ahead of the page, which ends here.
        db.record_move("r1", "/zw.bin", "/b.bin", false, true).unwrap();
        assert!(gate("/zw.bin").unwrap_err().is::<PageOutdated>());
    }

    /// A row at "/zw.bin" holding the identity of a placeholder made there
    /// anew must not be moved onto the file the user has at "/b.bin".
    #[test]
    fn a_server_rename_hands_no_identity_to_another_file() {
        let (tmp, db, root) = rename_fixture();
        let fs = crate::sync::local_fs::FakeFs::new(tmp.path());
        let abs = |rel: &str| Path::new(&root.local_path).join(rel.trim_start_matches('/'));
        std::fs::create_dir_all(&root.local_path).unwrap();
        std::fs::write(abs("/zw.bin"), "placeholder").unwrap();
        std::fs::write(abs("/b.bin"), "the file").unwrap();
        db.upsert_synced_with_version("r1", "/zw.bin", 11, 0, b"h", 3).unwrap();
        db.set_file_identity("r1", "/zw.bin", &fs.identity(&abs("/zw.bin")).unwrap()).unwrap();
        let matcher = IgnoreMatcher::from_patterns("");

        assert!(refuses_rename(&db, &fs, &root, "/zw.bin", "/b.bin"));
        let pair = ("/zw.bin", "/b.bin");
        assert!(mirror_server_rename(&db, &fs, &root, &matcher, pair, 0, false, false, |_| {}).is_none());
        assert!(db.get_file("r1", "/b.bin").unwrap().is_none());
        assert!(abs("/zw.bin").exists());

        // Nothing is taken while a local move is open, either.
        std::fs::remove_file(abs("/b.bin")).unwrap();
        db.upsert_synced_with_version("r1", "/c.bin", 1, 0, b"h", 1).unwrap();
        db.record_move("r1", "/c.bin", "/d.bin", false, true).unwrap();
        assert!(mirror_server_rename(&db, &fs, &root, &matcher, pair, 0, false, false, |_| {}).is_none());
        assert!(abs("/zw.bin").exists());
    }

    /// A file deleted or taken out of the folder is brought back as before.
    #[test]
    fn a_live_entry_brings_back_a_deleted_file() {
        let (tmp, db, root) = rename_fixture();
        let fs = crate::sync::local_fs::FakeFs::new(tmp.path());
        let abs = Path::new(&root.local_path).join("a.bin");
        std::fs::create_dir_all(&root.local_path).unwrap();
        std::fs::write(&abs, "content").unwrap();
        db.upsert_synced_with_version("r1", "/a.bin", 7, 0, b"h", 3).unwrap();
        db.set_file_identity("r1", "/a.bin", &fs.identity(&abs).unwrap()).unwrap();

        std::fs::rename(&abs, tmp.path().join("outside.bin")).unwrap();
        assert!(before_write(&db, &fs, &root, &abs, "/a.bin").is_ok());
        std::fs::remove_file(tmp.path().join("outside.bin")).unwrap();
        assert!(before_write(&db, &fs, &root, &abs, "/a.bin").is_ok());
    }

    #[test]
    fn a_page_older_than_a_local_move_would_take_the_file_back() {
        let (_tmp, db, _root) = rename_fixture();
        db.upsert_synced_with_version("r1", "/a.bin", 1, 1, b"h", 1).unwrap();
        db.set_server_file_id("r1", "/a.bin", "x").unwrap();
        // The page was fetched now and says the file is at /a.bin; before it is
        // applied the user moves the file.
        let entry = ServerFileEntry {
            id: "x".into(), path: "/a.bin".into(), ..entry(1)
        };
        db.record_move("r1", "/a.bin", "/zw.bin", false, true).unwrap();

        let plan = detect_renames(&db.list_server_file_ids("r1").unwrap(), &[entry]);
        assert_eq!(plan.renames, [("/zw.bin".to_string(), "/a.bin".to_string())]);
        assert!(!another_page(&db, "r1"), "so the page is not applied");
    }

    #[test]
    fn a_pull_stops_at_the_page_that_found_a_local_move() {
        let (_tmp, db, _root) = rename_fixture();
        db.upsert_synced_with_version("r1", "/a.bin", 1, 1, b"h", 0).unwrap();
        assert!(another_page(&db, "r1"));

        db.record_move("r1", "/a.bin", "/b.bin", false, true).unwrap();
        assert!(!another_page(&db, "r1"));
    }

    #[test]
    fn untracked_tombstone_deletes_nothing() {
        let (tmp, db, root) = rename_fixture();
        let base = std::path::PathBuf::from(&root.local_path);
        std::fs::create_dir_all(base.join("dir/sub")).unwrap();
        std::fs::write(base.join("dir/sub/keep.txt"), b"k").unwrap();
        std::fs::write(base.join("new.txt"), b"not uploaded yet").unwrap();
        db.upsert_file("r1", "/tracked.txt", 1, 1, b"h", SyncStatus::Synced, Some(b"h")).unwrap();

        for p in ["/", "", "//", "//new.txt", "/new.txt/", "/new.txt", "/dir", "/dir/sub"] {
            assert!(!stage_tombstone(&db, "r1", p).unwrap(), "{p:?} has no row");
        }
        assert!(base.join("new.txt").exists());
        assert!(base.join("dir/sub/keep.txt").exists());
        assert!(base.exists());

        assert!(stage_tombstone(&db, "r1", "/tracked.txt").unwrap(), "tracked rows are still staged");
        assert_eq!(db.get_file("r1", "/tracked.txt").unwrap().unwrap().sync_status, SyncStatus::PendingIncomingDelete);
        drop(tmp);
    }

    #[test]
    fn next_pagination_step_advances_to_last_entrys_seq_and_continues_on_full_page() {
        let page = ChangesPage { changes: vec![entry(5), entry(6), entry(9)], moves: vec![], next_cursor: Some(9) };
        let (cursor, should_continue) = next_pagination_step(0, &page);
        assert_eq!(cursor, 9, "cursor must advance to the last entry's own seq");
        assert!(should_continue, "a page carrying next_cursor must continue");
    }

    #[test]
    fn next_pagination_step_stops_on_a_short_page_but_still_advances() {
        let page = ChangesPage { changes: vec![entry(11)], moves: vec![], next_cursor: None };
        let (cursor, should_continue) = next_pagination_step(9, &page);
        assert_eq!(cursor, 11, "a short (final) page's entries must still be committed to the cursor");
        assert!(!should_continue, "next_cursor absent must stop pagination");
    }

    // ADR-0065: a directory move can be the only thing in a page (no ordinary
    // file changes alongside it, since the move's own rows no longer bump
    // seq). Pagination must still advance past it and must not mistake the
    // page for "caught up" -- both bugs would silently drop the move.
    #[test]
    fn next_pagination_step_advances_and_continues_on_a_moves_only_page() {
        let page = ChangesPage { changes: vec![], moves: vec![move_event(9)], next_cursor: Some(9) };
        let (cursor, should_continue) = next_pagination_step(0, &page);
        assert_eq!(cursor, 9, "cursor must advance to the move event's own seq");
        assert!(should_continue, "a moves-only page carrying next_cursor must continue");
    }

    // A page's true last seq can come from either source -- whichever one
    // actually holds the highest seq, not just whichever field happens to be
    // checked first.
    #[test]
    fn next_pagination_step_takes_the_higher_seq_across_both_sources() {
        let page = ChangesPage { changes: vec![entry(5)], moves: vec![move_event(9)], next_cursor: Some(9) };
        let (cursor, _) = next_pagination_step(0, &page);
        assert_eq!(cursor, 9, "the move's seq is higher than the file entry's and must win");

        let page = ChangesPage { changes: vec![entry(9)], moves: vec![move_event(5)], next_cursor: Some(9) };
        let (cursor, _) = next_pagination_step(0, &page);
        assert_eq!(cursor, 9, "the file entry's seq is higher than the move's and must win");
    }

    #[test]
    fn next_pagination_step_leaves_cursor_untouched_on_an_empty_page() {
        let page = ChangesPage { changes: vec![], moves: vec![], next_cursor: None };
        let (cursor, should_continue) = next_pagination_step(9, &page);
        assert_eq!(cursor, 9, "an empty page has nothing to advance to");
        assert!(!should_continue, "an empty page must never continue, even if next_cursor were set");
    }

    // The disk steps of a server update, as `apply_server_change` performs
    // them: resolve the row's path, stage next to it, publish onto it.
    #[test]
    fn a_server_update_replaces_the_nfd_file_instead_of_adding_an_nfc_one() {
        let (tmp, db, root) = rename_fixture();
        let dir = tmp.path().join("root");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("cafe\u{0301}.txt"), b"old").unwrap();
        let rel = "/caf\u{00E9}.txt";

        let local = resolve_row_path(&db, &root.id, Path::new(&root.local_path), rel).unwrap();
        crate::sync::download::StagedDownload::staged_for_test(&local, b"new")
            .publish(&local)
            .unwrap();

        assert_eq!(std::fs::read(dir.join("cafe\u{0301}.txt")).unwrap(), b"new");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    }
}
