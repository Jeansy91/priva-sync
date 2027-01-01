//! Upload path: walk pending rows, push them to the server in parallel
//! batches, surface progress + transfer records, and handle bulk-delete
//! confirmation gates.
//!
//! Everything that turns local-disk state into server-side state lives here:
//! single-shot PUT, chunked uploads, deletes, and the upload-side `with_retry`
//! invocations. Read-only and paused roots are short-circuited at the top.

use crate::db::{DeleteDirection, LocalDb, SyncStatus};
use anyhow::Result;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;
use tauri::Emitter;
use tracing::{debug, info, warn};

use super::delete_wave;
use super::engine_placeholders::record_dirty_dirs;
use super::failure::{leave_pending_on_auth_failure, leave_pending_without_contact, record_failure};
use super::local_fs::SystemFs;
use super::moves;
use super::paths::skip_linked_rel;
use super::retry::{is_connection_error, with_retry_throttled};
use super::snapshot;
use super::transfer_decide::{
    decide_upload_action, probe_row, upload_is_settled, LocalPresence, UploadAction,
};
use super::upload::{defer_in_use, upload_one, UploadScope};
use super::{
    delete_reached_server, hash_file, SyncEngine, TransferOp, TransferRecord,
    BULK_DELETE_ABSOLUTE_THRESHOLD, BULK_DELETE_MIN_FILES, BULK_DELETE_THRESHOLD,
    PRIORITY_YIELD_EVERY, TOTAL_REFRESH_INTERVAL, UPLOAD_BATCH_LIMIT, UPLOAD_CONCURRENCY_DEFAULT,
};
use super::engine_loop::root_is_skipped;
use crate::api::is_auth_failure;
use crate::cloud_files;
use crate::db::SyncRootEntry;

impl SyncEngine {
    pub(super) async fn process_uploads(&self, root: &SyncRootEntry) -> Result<()> {
        // Read-only roots never push anything to the server.
        if root.read_only {
            // A refused re-pointing after a server rename still wants a retry.
            let (db, root) = (self.db.clone(), root.clone());
            if let Err(e) = moves::blocking(move || moves::retarget_finished(&db, &SystemFs, &root)).await {
                warn!("cannot re-point moved placeholders: {e:#}");
            }
            return Ok(());
        }

        // Join disappeared rows against freshly staged files (ADR-0063)
        // immediately before the batch below is snapshotted -- not earlier
        // in sync_cycle. The detached walk (ADR-0056) keeps staging rows
        // concurrently with this cycle, so resolving any later than this
        // would still let a walk-staged rename target slip into a batch and
        // upload as a plain new file before any resolve pass saw it.
        if let Err(e) = self.resolve_disappeared(root).await {
            warn!("resolve_disappeared failed for '{}': {e}", root.name);
        }

        // Deletions wait until their wave is over and the bulk-delete guard
        // has seen it as a whole (ADR-0110).
        if self.gate_deletions(root).await? {
            return Ok(());
        }

        // One batch per cycle, not the whole queue (ADR-0056): during a first
        // sync the detached walk keeps staging rows while these upload, and
        // reading the full pending set each cycle would grow with the root.
        let mut pending = self.db.list_sendable_batch(&root.id, UPLOAD_BATCH_LIMIT)?;
        // A staged "new" file may be a moved one the resolve step came too
        // early for; its row takes over and the move goes first.
        let listed = pending.len();
        let (db, root_blk) = (self.db.clone(), root.clone());
        let mut pending = moves::blocking(move || {
            moves::prepare_upload_batch(&db, &SystemFs, &root_blk, &mut pending);
            Ok(pending)
        })
        .await?;
        // Nothing under a path whose server move is still outstanding goes out
        // (ADR-0101): an upload would occupy the destination, a delete could
        // hit the file under its old name.
        let held = moves::held_paths(&self.db, &root.id)?;
        pending.retain(|f| !moves::is_held(&held, &f.path));
        pending.retain(|f| {
            f.sync_status == SyncStatus::PendingDelete
                || !self.db.upload_waits_for_delete(&root.id, &f.path, f.is_dir).unwrap_or_else(|e| {
                    warn!("cannot check '{}' for a held deletion: {e:#}", f.path);
                    true
                })
        });
        // Neither uploaded nor deleted through a link (ADR-0105).
        let base = Path::new(&root.local_path);
        pending.retain(|f| {
            !skip_linked_rel(&self.db, &SystemFs, &root.id, base, &f.path).unwrap_or_else(|e| {
                warn!("cannot check '{}' for links: {e:#}", f.path);
                true
            })
        });
        if pending.is_empty() && listed > 0 {
            return Ok(());
        }
        if pending.is_empty() {
            // The queue really is empty — this drain is over. Reset the
            // cross-batch tally and clear the UI's progress row; the "done"
            // signal belongs here rather than at the end of every batch.
            if self
                .upload_progress
                .lock()
                .unwrap()
                .remove(&root.id)
                .is_some()
            {
                self.emit_progress_done(&root.id);
            }
            return Ok(());
        }
        // Both mean the same thing to the caller — there is more queue behind
        // this batch, so ask for another cycle rather than waiting for the
        // poll tick. A full batch says so by its size; a preempted one by
        // having stopped early.
        // (Not when rows are held back: they would fill every batch again.)
        let mut more_waiting = pending.len() == UPLOAD_BATCH_LIMIT;

        // The lane as it stood when this batch was read (ADR-0059). The batch
        // already carries whatever was in it; what the checks below watch for
        // is an *arrival* since — a change the user made while this batch was
        // running. Counting arrivals rather than asking "is the lane
        // non-empty" is what keeps a deferred, still-growing file from making
        // every batch preempt itself.
        let arrivals_at_start = self.lane_arrivals.load(Ordering::Relaxed);

        // Re-evaluate each pending file right before uploading:
        // hash the current local content and compare against the last known
        // server hash.  This catches cases where:
        //  - the file was reverted to its server version between staging and now
        //  - download_file wrote the file and the watcher re-staged it before
        //    the DB was updated
        let mut to_upload: Vec<crate::db::LocalFile> = Vec::new();
        for (examined, file) in pending.iter().enumerate() {
            // Cut the batch short once a live change has entered the lane
            // since we started (ADR-0059) — what is collected so far still
            // goes out, and the nudge at the end of this function brings up
            // the next cycle, which reads the lane first. Everything left in
            // `pending` simply stays pending; the batch is a window on the
            // queue, not a claim on it.
            if examined > 0
                && examined % PRIORITY_YIELD_EVERY == 0
                && self.lane_arrived_since(arrivals_at_start)
            {
                debug!(
                    "upload batch for '{}' preempted after {examined} rows — \
                     live change waiting in the priority lane",
                    root.name,
                );
                more_waiting = true;
                break;
            }

            // Before any path lookup: a delete needs none.
            if file.sync_status == SyncStatus::PendingDelete {
                to_upload.push(file.clone());
                continue;
            }

            let (local_path, presence) = probe_row(
                &self.db, &root.id, Path::new(&root.local_path), &file.path,
            );

            match presence {
                LocalPresence::Gone => {
                    // Created and removed again before this cycle reached it —
                    // the server copy goes too.
                    to_upload.push(file.clone());
                    continue;
                }
                LocalPresence::Unreadable(e) => {
                    // Not a deletion: the filesystem simply would not answer.
                    // Surface it and retry rather than removing the file
                    // server-side on the strength of an unreadable stat.
                    let err = anyhow::Error::new(e).context(format!("cannot stat '{}'", file.path));
                    record_failure(
                        "stat",
                        "upload",
                        &file.path,
                        &err,
                        file.attempt_count + 1,
                        |next_retry| {
                            let _ = self.db.set_failed(
                                &root.id,
                                &file.path,
                                &err.to_string(),
                                next_retry,
                            );
                        },
                        |payload| {
                            self.app.emit("sync_failure", payload).ok();
                        },
                    );
                    continue;
                }
                LocalPresence::Present { size, mtime } => {
                    // Still being written? Then this is a fragment, not the
                    // file the user copied in. Refresh the row's size/mtime so
                    // the next cycle compares against something current — that
                    // also carries the settle forward when the watcher event
                    // for the final write never arrives — and leave it pending.
                    // Deliberately before `hash_file`: re-reading a growing
                    // multi-gigabyte file every cycle is the expensive half.
                    if !file.is_dir && !upload_is_settled(file.size, file.mtime, size, mtime) {
                        debug!("upload deferred, '{}' still being written", file.path);
                        let _ = self
                            .db
                            .set_staged_metadata(&root.id, &file.path, size, mtime);
                        continue;
                    }
                }
            }

            // is_dir entries have no content to hash — forward them as-is.
            // run_uploads has a dedicated branch (create_directory instead
            // of upload_file). Otherwise File::open on a directory fails
            // with "permission denied".
            if file.is_dir {
                to_upload.push(file.clone());
                continue;
            }

            // Cheap before the full read below: an open database would
            // otherwise be hashed in full every cycle only for the snapshot
            // to refuse it (ADR-0077).
            if let Some(reason) = snapshot::check_in_use(&local_path) {
                defer_in_use(&self.db, &self.app, &root.id, &file.path, reason);
                continue;
            }

            let identity = crate::identity::read(&local_path).ok();
            let sent = moves::in_flight(&self.db, &root.id, &file.path, identity);
            match hash_file(&local_path) {
                Ok(current_hash) => {
                    // server_hash is what the server last acknowledged
                    let already_synced = file
                        .server_hash
                        .as_deref()
                        .map(|sh| sh == current_hash.as_slice())
                        .unwrap_or(false);

                    // Not when it was renamed while being read: the row at this
                    // path may be another file's by now.
                    let _gate = self.db.gate();
                    let here = matches!(
                        moves::arrived_at(&self.db, &root.id, &file.path, &sent),
                        Ok(Some(now)) if now == file.path
                    );
                    if already_synced && here {
                        if let Err(error) = self.snapshot_store.discard_session(
                            &self.db,
                            &root.server_root_id,
                            &file.path,
                        ) {
                            warn!("cannot discard upload session for '{}': {error:#}", file.path);
                        }
                        // Local file is identical to server — just fix the status.
                        info!("skip upload (hash match): {}", file.path);
                        let _ = self.db.set_synced(&root.id, &file.path, &current_hash);
                        // Convert to an in-sync placeholder so the Status column
                        // shows "Available on this device" instead of no info.
                        super::upload::log_convert(
                            &local_path, cloud_files::convert_to_placeholder(&local_path, &file.path, false),
                        );
                        super::refresh_identity(&self.db, &root.id, &file.path, &local_path);
                        let _ = moves::mark_synced(&self.db, &super::local_fs::SystemFs, &root.id, &local_path, &file.path);
                    } else if !already_synced {
                        // Carry the hash that was just computed, not the one
                        // the database happens to hold: the upload states it
                        // to the server, which has no other way to verify what
                        // it received.
                        let mut queued = file.clone();
                        queued.content_hash = current_hash;
                        to_upload.push(queued);
                    }
                }
                Err(e) => {
                    warn!("cannot hash '{}', skipping: {e}", file.path);
                }
            }
        }

        if to_upload.is_empty() {
            // A full batch that filtered down to nothing (everything in it
            // still being written, say) still means there is more queue behind
            // it — ask for the next cycle rather than stalling the drain until
            // the poll tick.
            if more_waiting {
                self.sync_now.notify_one();
            }
            return Ok(());
        }

        // A pause or removal may have landed while the batch was assembled.
        // Removal scrubs placeholders, which stages deletions that must not go
        // out.
        if self.should_skip(&root.id) {
            return Ok(());
        }

        // One run for the whole batch. It checks the same arrival mark before
        // it starts each file, so the transfer half can be cut short too
        // (ADR-0059) without a barrier every N files (ADR-0091).
        let result = self.run_uploads(root, to_upload, arrivals_at_start).await;
        if matches!(result, Ok(true)) {
            debug!(
                "upload batch for '{}' cut short — live change waiting in the priority lane",
                root.name,
            );
            more_waiting = true;
        }

        // More is waiting: either this batch filled up, or it stopped early
        // for a live change. Ask for another cycle now rather than letting the
        // queue idle until the 30s poll — during a first sync that difference
        // is hours (ADR-0056).
        if more_waiting {
            self.sync_now.notify_one();
        }
        result.map(|_| ())
    }

    /// Judge the deletions waiting to be sent (ADR-0110). `true` when the
    /// bulk-delete guard paused the root, which ends this cycle.
    async fn gate_deletions(&self, root: &SyncRootEntry) -> Result<bool> {
        // Removal scrubs placeholders, which stages deletions that must neither
        // go out nor raise the warning.
        if self.should_skip(&root.id) {
            return Ok(false);
        }
        // Events not yet staged may hold more of the wave.
        tokio::task::yield_now().await;
        let busy = self.events_buffered.load(Ordering::Relaxed) || self.walk_in_flight(&root.id);
        let due = {
            let mut waves = self.delete_waves.lock().unwrap();
            delete_wave::check(&self.db, &mut waves, &root.id, busy, Instant::now())?
        };
        if !due {
            return Ok(false);
        }
        // The second look for what is still only gone from its path: the guard
        // judges all that is recorded, also when the wait is cut short.
        if self.db.count_waiting_deletes(&root.id)?.1 > 0 {
            if let Err(e) = self.resolve_disappeared(root).await {
                warn!("resolve_disappeared failed for '{}': {e}", root.name);
            }
        }
        let total_tracked = self.db.count_tracked_files(&root.id).unwrap_or(0);
        let Some(delete_count) = delete_wave::release(&self.db, &root.id, total_tracked)? else {
            return Ok(false);
        };
        warn!(
            "bulk-delete guard triggered for '{}': {} of {} files \
             staged for deletion — auto-pausing root, awaiting user decision",
            root.name, delete_count, total_tracked,
        );
        self.app
            .emit(
                "sync:bulk_delete_warning",
                serde_json::json!({
                    "root_id":      root.id,
                    "root_name":    root.name,
                    "delete_count": delete_count,
                    "total_count":  total_tracked,
                    "direction":    "outgoing",
                }),
            )
            .ok();
        self.os_notify(
            "PrivaSync — Massenlöschung erkannt",
            &format!(
                "{}: {} von {} Dateien zur Löschung markiert. Sync pausiert — bitte bestätigen.",
                root.name, delete_count, total_tracked,
            ),
        );
        Ok(true)
    }

    /// Whether a row entered the priority lane since `mark` was taken — the
    /// preemption signal (ADR-0059). A relaxed load: the count only ever
    /// grows, and reacting one check later costs nothing.
    fn lane_arrived_since(&self, mark: u64) -> bool {
        self.lane_arrivals.load(Ordering::Relaxed) > mark
    }

    /// Inner upload loop — called after the bulk-delete guard has run.
    /// Runs up to `UPLOAD_CONCURRENCY_DEFAULT` (or configured) transfers in
    /// parallel, fed through a sliding window (ADR-0091): a new file is
    /// spawned as soon as one finishes, so there is no barrier in which only
    /// the slowest file of a group is still running.
    ///
    /// Before each file is spawned, the priority-lane arrival count is compared
    /// with `mark` (ADR-0059). Once a live change has arrived, nothing more is
    /// started, the in-flight tasks are drained, and `Ok(true)` reports the
    /// preemption. Files never started stay pending in the DB.
    async fn run_uploads(
        &self,
        root: &SyncRootEntry,
        to_upload: Vec<crate::db::LocalFile>,
        mark: u64,
    ) -> Result<bool> {
        if to_upload.is_empty() {
            return Ok(false);
        }

        // What the progress bar counts against is the root's whole outstanding
        // queue, not this batch (ADR-0056). `to_upload.len()` is capped at
        // UPLOAD_BATCH_LIMIT, so using it showed "1999 von 1999" while tens of
        // thousands of files were still waiting — and it reset with every
        // batch instead of moving on.
        //
        // `done_before` carries the files this drain already finished in
        // earlier batches, so the bar keeps climbing across batch boundaries
        // and only resets once the root actually runs dry (in
        // `process_uploads`).
        let done_before = self
            .upload_progress
            .lock()
            .unwrap()
            .get(&root.id)
            .copied()
            .unwrap_or(0);
        let outstanding = self.db.count_pending(&root.id).unwrap_or(to_upload.len());
        // Shared and refreshed while the batch runs (see the join loop below).
        // Read once at batch start, it went stale the moment the detached walk
        // staged the next directory: the per-root "x von y" then showed a `y`
        // smaller than the "(z ausstehend)" in the status line, which is a
        // contradiction — `y` counts the same queue plus what is already done.
        let total = Arc::new(AtomicUsize::new(done_before + outstanding));

        let concurrency = self
            .db
            .config_get("upload_concurrency")
            .ok()
            .flatten()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(UPLOAD_CONCURRENCY_DEFAULT)
            .clamp(1, 8);
        info!(
            "uploading {} file(s) of {} outstanding for '{}' (concurrency {})",
            to_upload.len(),
            outstanding,
            root.name,
            concurrency
        );

        // Not one snapshot for the batch: a batch outlives the access token, and
        // every request after its expiry came back 401. Each request
        // takes the current token through `AuthedApi::call` instead.
        if !self.api.is_authenticated().await {
            return Err(anyhow::Error::new(crate::api::NotAuthenticated));
        }
        let api = self.api.clone();
        let db = self.db.clone();
        let app = self.app.clone();
        let sem = Arc::new(tokio::sync::Semaphore::new(concurrency));
        // Atomic counter so progress increments correctly across parallel tasks.
        let done = Arc::new(AtomicUsize::new(0));
        // Per-cycle transfer log for the OS notification summary.
        let transfers = self.transfers.clone();
        // Directories whose Explorer status these uploads invalidate.
        let dirty = self.dirty_dirs.clone();
        let snapshot_store = self.snapshot_store.clone();

        let task_root = root.clone();
        // Deletes of folders wait until everything else of the batch is done:
        // one takes along whatever is below it on the server.
        let folder_deletes = Arc::new(std::sync::Mutex::new(Vec::new()));
        // Owned root fields needed inside 'static tasks.
        let root_id = root.id.clone();
        let root_name = root.name.clone();
        let root_local = root.local_path.clone();
        let root_server_id = root.server_root_id.clone();
        // Copy: routes each REST call to /shared-mounts vs /sync-roots (ADR-0011).
        let root_is_mount = root.is_mount();

        let mut join_set = tokio::task::JoinSet::new();

        // Spawns the transfer task for one file. Tasks are started lazily by
        // the refill loop below, so everything a task needs is cloned here.
        let spawn_one = |join_set: &mut tokio::task::JoinSet<()>, file: crate::db::LocalFile| {
            let api = api.clone();
            let db = db.clone();
            let app = app.clone();
            let sem = sem.clone();
            let done = done.clone();
            let total = total.clone();
            let transfers = transfers.clone();
            let dirty = dirty.clone();
            let snapshot_store = snapshot_store.clone();
            let root_id = root_id.clone();
            let root_name = root_name.clone();
            let root_server_id = root_server_id.clone();
            let root_local = root_local.clone();
            let task_root = task_root.clone();
            let folder_deletes = folder_deletes.clone();

            join_set.spawn(async move {
                // No task-wide permit here: each network attempt below
                // acquires its own slot via `with_retry_throttled` (or an
                // inline acquire for the delta path), and releases it while
                // backing off from a transient failure. Holding one permit
                // for the whole task — including retry sleeps — would let a
                // few persistently-failing files occupy every concurrency
                // slot for the whole backoff window and starve the rest of
                // the queue.
                let (local_path, presence) = if file.sync_status == SyncStatus::PendingDelete {
                    (std::path::PathBuf::new(), LocalPresence::Gone)
                } else {
                    probe_row(&db, &root_id, Path::new(&root_local), &file.path)
                };

                // Re-probed here because `process_uploads` ran before the queue
                // did: the file may have vanished since. `Unreadable` stays out
                // of the delete branch on purpose — it falls through to Upload,
                // where opening the file fails and records a retryable failure.
                let is_delete = matches!(presence, LocalPresence::Gone);
                let action    = if is_delete { "delete" } else { "upload" };

                // Uploading, deleting or creating an entry clears the Explorer
                // status of every directory above it — recorded here so the
                // settled end of the cycle can put it back.
                record_dirty_dirs(&dirty, &root_id, &file.path, file.is_dir && !is_delete);

                // "This file is transferring now" — emitted from inside the
                // retry closures below, which run *after* the concurrency
                // permit is acquired, never here.
                //
                // Announcing it at spawn time was wrong twice over. Spawned
                // tasks queue for a permit before transferring anything, so
                // the UI's set of in-flight files was every spawned task: it
                // named a file that had not started, and the counter it
                // carried was the one captured at spawn — which is why the
                // number sat still while 6 MB/s were going out. The counter
                // itself advances on completion (further down), so both halves
                // now describe work that is actually happening.
                let announce = {
                    let app     = app.clone();
                    let root_id = root_id.clone();
                    let path    = file.path.clone();
                    let done    = done.clone();
                    let total   = total.clone();
                    move || {
                        app.emit("sync_progress", serde_json::json!({
                            "root_id": root_id,
                            "current": done_before + done.load(std::sync::atomic::Ordering::Relaxed),
                            "total":   total.load(std::sync::atomic::Ordering::Relaxed),
                            "file":    path,
                            "action":  action,
                        })).ok();
                    }
                };

                // The file may have turned up elsewhere since it was queued;
                // the move detection takes the row from here. Off the worker:
                // this locates and may hash the file.
                let decided = decide_upload_action(file.is_dir, is_delete);
                let skipped = matches!(decided, UploadAction::Delete) && root_is_skipped(&db, &root_id);
                let held_back = matches!(decided, UploadAction::Delete)
                    && !file.is_dir
                    && !skipped
                    && {
                        let (db, root, row) = (db.clone(), task_root.clone(), file.clone());
                        !moves::blocking(move || Ok(moves::may_delete(&db, &SystemFs, &root, &row)))
                            .await
                            .unwrap_or(false)
                    };

                match decided {
                    UploadAction::CreateDir => {
                        // Leerer Ordner: kein File-Upload, sondern POST /directories.
                        let path = file.path.clone();
                        let (rsid, p) = (&root_server_id, &path);
                        let identity = crate::identity::read(&local_path).ok();
                        let sent = moves::in_flight(&db, &root_id, &file.path, identity);
                        match with_retry_throttled(&sem, &path, || {
                            announce();
                            api.call(|snap| async move { snap.create_directory(rsid, p, root_is_mount).await })
                        }).await {
                            Ok(server_id) => {
                                // Synced ohne Server-Hash — Dirs haben keinen Inhalt.
                                let _gate = db.gate();
                                let now = moves::record_upload(&db, &root_id, &file.path, &sent, &[], 0)
                                    .ok()
                                    .flatten()
                                    .map(|r| r.path);
                                // Persist the server file id right away so a later
                                // move of this (possibly empty) directory is
                                // recognised as a rename instead of delete+create —
                                // without it an empty-dir move toasts as "gelöscht"
                                //. Skipped when the endpoint returned no id.
                                if let Some(now) = now.filter(|_| !server_id.is_empty()) {
                                    let _ = db.set_server_file_id(&root_id, &now, &server_id);
                                }
                                if let Ok(mut v) = transfers.lock() {
                                    v.push(TransferRecord {
                                        op: TransferOp::Uploaded,
                                        path: file.path.clone(),
                                        root_name: root_name.clone(),
                                    });
                                }
                                info!("created remote directory: {}", file.path);
                            }
                            Err(e) if is_auth_failure(&e) => leave_pending_on_auth_failure(&file.path, &e),
                            Err(e) if is_connection_error(&e) => leave_pending_without_contact(&db, &root_id, &file.path, &e),
                            Err(e) => {
                                let next_attempt = file.attempt_count + 1;
                                record_failure(
                                    "create_directory", "upload", &file.path, &e, next_attempt,
                                    |next_retry| { let _ = db.set_failed(&root_id, &file.path, &e.to_string(), next_retry); },
                                    |payload| { app.emit("sync_failure", payload).ok(); },
                                );
                            }
                        }
                    }
                    // Checked here, after the row was read and the file
                    // probed: a deletion caused by removing the root can only
                    // be seen once the root is already paused. The row stays.
                    UploadAction::Delete if skipped || root_is_skipped(&db, &root_id) => {}
                    UploadAction::Delete if file.is_dir => {
                        if let Ok(mut later) = folder_deletes.lock() {
                            later.push(file.clone());
                        }
                    }
                    UploadAction::Delete if held_back => {
                        if let Err(e) = db.set_status(&root_id, &file.path, SyncStatus::Disappeared) {
                            warn!("cannot hold back the delete of '{}': {e:#}", file.path);
                        }
                    }
                    UploadAction::Delete => {
                        if let Err(error) = snapshot_store.discard_session(
                            &db, &root_server_id, &file.path,
                        ) {
                            warn!("cannot discard upload session for '{}': {error:#}", file.path);
                        }
                        let path = file.path.clone();
                        let known_version = file.server_version;
                        let (rsid, p) = (&root_server_id, &path);
                        let sent = moves::in_flight(&db, &root_id, &file.path, file.file_identity.clone());
                        match with_retry_throttled(&sem, &path, || {
                            announce();
                            api.call(|snap| async move { snap.delete_file(rsid, p, known_version, root_is_mount).await })
                        }).await {
                            Ok(crate::api::DeleteOutcome::Deleted) => {
                                let _ = moves::forget_deleted(&db, &task_root, &file.path, &sent);
                                // A row the server never held (retired rename
                                // source) deleted nothing visible.
                                if delete_reached_server(&file) {
                                    if let Ok(mut v) = transfers.lock() {
                                        v.push(TransferRecord {
                                            op: TransferOp::Deleted,
                                            path: file.path.clone(),
                                            root_name: root_name.clone(),
                                        });
                                    }
                                }
                            }
                            Ok(crate::api::DeleteOutcome::Conflict { server_version }) => {
                                // Someone wrote a newer version than the one
                                // this delete was decided against. Their change
                                // wins over our removal: drop the pending row so
                                // the delete is not retried, and let the pull
                                // bring the new version down. Without the
                                // If-Match the delete would simply have gone
                                // through and their edit would be gone.
                                warn!(
                                    "delete of '{}' rejected: server moved to version {server_version} \
                                     — keeping the server's copy, dropping the local delete",
                                    file.path,
                                );
                                let _ = moves::forget_deleted(&db, &task_root, &file.path, &sent);
                                app.emit("sync_conflict", serde_json::json!({
                                    "path":   file.path,
                                    "reason": "delete_version_conflict",
                                })).ok();
                            }
                            Err(e) if is_auth_failure(&e) => leave_pending_on_auth_failure(&file.path, &e),
                            Err(e) if is_connection_error(&e) => leave_pending_without_contact(&db, &root_id, &file.path, &e),
                            Err(e) => {
                                let next_attempt = file.attempt_count + 1;
                                record_failure(
                                    "delete", "delete", &file.path, &e, next_attempt,
                                    |next_retry| { let _ = db.set_failed(&root_id, &file.path, &e.to_string(), next_retry); },
                                    |payload| { app.emit("sync_failure", payload).ok(); },
                                );
                            }
                        }
                    }
                    UploadAction::Upload => {
                        let scope = UploadScope {
                            api: &api, db: &db, app: &app, sem: &sem, transfers: &transfers,
                            snapshot_store: &snapshot_store,
                            root_id: &root_id, root_name: &root_name,
                            root_server_id: &root_server_id, root_is_mount,
                        };
                        upload_one(&scope, &file, &local_path, &announce).await;
                    }
                }

                // Per-file Done — damit das UI parallele Uploads einzeln
                // verfolgen kann. Hier, nach dem Transfer, wird auch
                // hochgezählt: `current` zählt erledigte Dateien, nicht
                // gestartete Tasks.
                let current = done_before
                    + done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                app.emit("sync_progress", serde_json::json!({
                    "root_id": root_id,
                    "current": current,
                    "total":   total.load(std::sync::atomic::Ordering::Relaxed),
                    "file":    file.path,
                    "action":  "file_done",
                })).ok();

                // Update pending status display after each file. Derive the
                // status from the live counts — hardcoding "syncing" here
                // races the engine's final overall_status emit: if this
                // last per-file event lands at the listener AFTER the "idle"
                // emit, the tray gets stuck on Synchronisiert… until the
                // user kicks it manually.
                //
                // Counted, not listed: this runs after every single file, and
                // `list_pending_all` materialised every pending row of the
                // system each time — 22k rows per uploaded photo during a
                // first sync.
                let (pending_count, conflict_count) =
                    db.pending_counts_all().unwrap_or((0, 0));
                let derived = if conflict_count > 0 { "conflict" }
                              else if pending_count > 0 { "syncing" }
                              else { "idle" };
                app.emit("sync_status_changed", serde_json::json!({
                    "pending_count":  pending_count,
                    "conflict_count": conflict_count,
                    "status":         derived,
                })).ok();
            });
        };

        // Window of tasks in flight. Tasks wait on the semaphore per network
        // attempt (and release it while backing off), so the window must be
        // larger than `concurrency`: with exactly `concurrency` tasks, a task
        // sleeping in retry backoff would hold a window slot without using a
        // permit and leave the transfer slot idle. Twice the concurrency keeps
        // every permit busy while still bounding spawned tasks, and lets a
        // few files sit in backoff without stalling the rest.
        let window = concurrency * 2;
        let mut files = to_upload.into_iter();
        let mut remaining = files.len();
        let mut preempted = false;

        // Refill, then wait for one task to finish, until nothing is left. The
        // denominator is refreshed as tasks finish. The walk is staging into
        // the same queue while this runs (ADR-0056), so a total fixed at batch
        // start would be overtaken by the status line's outstanding count
        // within seconds. Throttled: this is one COUNT, but it would otherwise
        // run per completed file.
        let mut last_total_refresh = std::time::Instant::now();
        loop {
            let budget = spawn_budget(join_set.len(), window, remaining, preempted);
            for _ in 0..budget {
                if self.lane_arrived_since(mark) {
                    preempted = true;
                    break;
                }
                if let Some(file) = files.next() {
                    remaining -= 1;
                    spawn_one(&mut join_set, file);
                }
            }
            let Some(result) = join_set.join_next().await else {
                break;
            };
            if let Err(e) = result {
                warn!("upload task panicked: {e}");
            }
            if last_total_refresh.elapsed() >= TOTAL_REFRESH_INTERVAL {
                if let Ok(outstanding) = self.db.count_pending(&root.id) {
                    let done_now = done.load(std::sync::atomic::Ordering::Relaxed);
                    total.store(
                        done_before + done_now + outstanding,
                        std::sync::atomic::Ordering::Relaxed,
                    );
                }
                last_total_refresh = std::time::Instant::now();
            }
        }

        // With nothing else in flight. Outermost first: a delete answers those
        // of the folders below. Skipped ones stay queued.
        let folders = std::mem::take(&mut *folder_deletes.lock().unwrap_or_else(|e| e.into_inner()));
        let slots = tokio::sync::Semaphore::new(moves::FOLDER_DELETES);
        moves::delete_outermost_first(
            folders,
            || preempted || root_is_skipped(&self.db, &root.id),
            |folder| {
                let slots = &slots;
                async move { self.delete_folder_row(root, &folder, slots).await }
            },
        )
        .await;

        // Carry this batch's tally into the next one, so the bar continues
        // instead of restarting. Cleared by `process_uploads` once the root's
        // queue is empty — that, not the end of a batch, is the end of a drain.
        self.upload_progress.lock().unwrap().insert(
            root.id.clone(),
            done_before + done.load(std::sync::atomic::Ordering::Relaxed),
        );

        // No progress-done here: with a batched queue the end of a batch is not
        // the end of the work, and clearing the UI's progress row between
        // batches made the transfer look finished every 2000 files.

        Ok(preempted)
    }

    async fn delete_folder_row(
        &self, root: &SyncRootEntry, folder: &crate::db::LocalFile, slots: &tokio::sync::Semaphore,
    ) {
        // Gone with a folder above it.
        if matches!(self.db.get_file(&root.id, &folder.path), Ok(None)) {
            return;
        }
        let may = {
            let (db, root, row) = (self.db.clone(), root.clone(), folder.clone());
            moves::blocking(move || Ok(moves::may_delete(&db, &SystemFs, &root, &row))).await.unwrap_or(false)
        };
        if !may {
            if let Err(e) = self.db.set_status(&root.id, &folder.path, SyncStatus::Disappeared) {
                warn!("cannot hold back the delete of '{}': {e:#}", folder.path);
            }
            return;
        }
        match moves::delete_folder(&self.db, &self.api, root, folder, slots).await {
            Ok(moves::FolderDelete::Deleted) => {
                if delete_reached_server(folder) {
                    if let Ok(mut v) = self.transfers.lock() {
                        v.push(TransferRecord {
                            op: TransferOp::Deleted,
                            path: folder.path.clone(),
                            root_name: root.name.clone(),
                        });
                    }
                }
            }
            Ok(_) => {}
            Err(e) if is_auth_failure(&e) => leave_pending_on_auth_failure(&folder.path, &e),
            Err(e) if is_connection_error(&e) => leave_pending_without_contact(&self.db, &root.id, &folder.path, &e),
            Err(e) => {
                record_failure(
                    "delete", "delete", &folder.path, &e, folder.attempt_count + 1,
                    |next_retry| { let _ = self.db.set_failed(&root.id, &folder.path, &e.to_string(), next_retry); },
                    |payload| { self.app.emit("sync_failure", payload).ok(); },
                );
            }
        }
    }
}

/// The guard of both directions: when the deletions nobody has confirmed are
/// suspicious, pause the root, note what the dialog is going to count and
/// return that number.
///
/// Confirmed entries are as good as gone, so the rest is measured against the
/// files that remain. The pause keeps the next cycle from asking again.
pub(super) fn hold_bulk_delete(
    db: &LocalDb, root_id: &str, direction: DeleteDirection, total_tracked: usize,
) -> Result<Option<usize>> {
    let (all, unconfirmed) = db.count_bulk_delete(root_id, direction)?;
    let min = match direction {
        DeleteDirection::Outgoing => BULK_DELETE_MIN_FILES,
        DeleteDirection::Incoming => 1,
    };
    let remaining = total_tracked.saturating_sub(all - unconfirmed);
    if unconfirmed < min || !bulk_delete_should_trigger(unconfirmed, remaining) {
        return Ok(None);
    }
    if let Err(e) = db.set_sync_root_paused(root_id, true) {
        warn!("failed to auto-pause '{root_id}': {e:#}");
    }
    db.mark_bulk_delete_shown(root_id, direction)?;
    Ok(Some(all))
}

/// How many more upload tasks the sliding window may start right now
/// (ADR-0091): fill up to `window`, never more than `remaining` files, and
/// nothing at all once the batch has been preempted. Pure so the refill
/// decision is testable without a `SyncEngine`.
fn spawn_budget(in_flight: usize, window: usize, remaining: usize, preempted: bool) -> usize {
    if preempted {
        return 0;
    }
    window.saturating_sub(in_flight).min(remaining)
}

/// Pure bulk-delete guard math (see [`BULK_DELETE_THRESHOLD`]): the deleted
/// share of tracked files, compared by the caller against the threshold and
/// also reused for the warn/notify message. Split out from `process_uploads`
/// so the guard's math is unit-testable without a `SyncEngine`. Callers still
/// gate on [`BULK_DELETE_MIN_FILES`] before computing `total_tracked` — tiny
/// roots never trigger this check.
fn bulk_delete_ratio(delete_count: usize, total_tracked: usize) -> f64 {
    delete_count as f64 / total_tracked.max(1) as f64
}

/// Whether the bulk-delete guard should pause and ask (ADR-0064): the ratio
/// alone scales in the wrong direction on a huge root — a million-file root
/// needs 300k deletions to trip 30% — so a raw count past
/// [`BULK_DELETE_ABSOLUTE_THRESHOLD`] trips it too, independent of ratio.
pub(super) fn bulk_delete_should_trigger(delete_count: usize, total_tracked: usize) -> bool {
    bulk_delete_ratio(delete_count, total_tracked) > BULK_DELETE_THRESHOLD
        || delete_count > BULK_DELETE_ABSOLUTE_THRESHOLD
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spawn_budget_fills_the_window_up_to_remaining() {
        assert_eq!(spawn_budget(0, 6, 100, false), 6);
        assert_eq!(spawn_budget(4, 6, 100, false), 2);
        assert_eq!(spawn_budget(0, 6, 3, false), 3);
    }

    #[test]
    fn spawn_budget_is_zero_when_window_full_or_queue_empty() {
        assert_eq!(spawn_budget(6, 6, 100, false), 0);
        assert_eq!(spawn_budget(7, 6, 100, false), 0);
        assert_eq!(spawn_budget(2, 6, 0, false), 0);
    }

    #[test]
    fn spawn_budget_is_zero_once_preempted() {
        assert_eq!(spawn_budget(0, 6, 100, true), 0);
        assert_eq!(spawn_budget(3, 6, 100, true), 0);
    }

    // The ratio alone never trips on a huge root: 5000 deletions out of 2M
    // tracked files is 0.25%, nowhere near 30% — exactly the case
    // BULK_DELETE_ABSOLUTE_THRESHOLD exists to catch (ADR-0064).
    #[test]
    fn bulk_delete_should_trigger_fires_on_absolute_count_even_with_tiny_ratio() {
        assert!(bulk_delete_should_trigger(
            BULK_DELETE_ABSOLUTE_THRESHOLD + 1,
            2_000_000
        ));
        assert!(
            !bulk_delete_should_trigger(BULK_DELETE_ABSOLUTE_THRESHOLD, 2_000_000),
            "boundary is exclusive, like the ratio"
        );
    }

    #[test]
    fn bulk_delete_should_trigger_still_fires_on_ratio_alone() {
        assert!(
            bulk_delete_should_trigger(4, 10),
            "40% of a small root must still trigger"
        );
        assert!(
            !bulk_delete_should_trigger(1, 10),
            "10% of a small root must not trigger"
        );
    }

    // Below BULK_DELETE_MIN_FILES the caller never even calls this (guarded
    // inline), but the pure ratio math itself must still hold: a 2-of-3 batch
    // (66%) clears the 30% threshold regardless of the absolute count.
    #[test]
    fn bulk_delete_ratio_flags_high_share() {
        assert!(
            bulk_delete_ratio(2, 3) > BULK_DELETE_THRESHOLD,
            "2/3 = 66% must exceed 30%"
        );
        assert!(
            bulk_delete_ratio(1, 10) <= BULK_DELETE_THRESHOLD,
            "1/10 = 10% must stay under 30%"
        );
    }

    // Exactly at the threshold must NOT trigger — the guard is "greater than",
    // not "greater than or equal", so a clean 30% batch is not flagged.
    #[test]
    fn bulk_delete_ratio_boundary_is_exclusive() {
        assert_eq!(
            bulk_delete_ratio(3, 10),
            BULK_DELETE_THRESHOLD,
            "exactly 30%"
        );
        assert!(
            bulk_delete_ratio(3, 10) <= BULK_DELETE_THRESHOLD,
            "exactly 30% must not exceed"
        );
        assert!(
            bulk_delete_ratio(31, 100) > BULK_DELETE_THRESHOLD,
            "30.001% must exceed"
        );
    }

    // total_tracked=0 must not divide by zero or panic — the guard degrades to
    // "every delete looks like 100%", handled via total_tracked.max(1).
    #[test]
    fn bulk_delete_ratio_handles_zero_total_tracked() {
        assert_eq!(bulk_delete_ratio(5, 0), 5.0);
    }
}

/// What a bulk-delete confirmation covers (ADR-0109).
#[cfg(test)]
mod confirmation_tests {
    use super::*;
    use crate::db::DeleteDirection::{Incoming, Outgoing};
    use crate::test_support::temp_dir;

    const FILES: usize = 100;

    struct World {
        tmp: tempfile::TempDir,
        db:  LocalDb,
    }

    impl World {
        /// A root with `FILES` synced files in `/d` and its row.
        fn new() -> Self {
            let tmp = temp_dir();
            let db = LocalDb::open(tmp.path().join("db.sqlite")).unwrap();
            db.upsert_sync_root("r1", "R", "/r", "srv", "eager", false, "owned").unwrap();
            db.upsert_dir("r1", "/d", SyncStatus::Synced).unwrap();
            for i in 0..FILES {
                db.upsert_file("r1", &Self::file(i), 1, 1, b"h", SyncStatus::Synced, Some(b"h")).unwrap();
            }
            Self { tmp, db }
        }

        fn file(i: usize) -> String {
            format!("/d/{i:03}")
        }

        fn stage(&self, direction: DeleteDirection, files: std::ops::Range<usize>) {
            for i in files {
                let status = match direction {
                    Outgoing => SyncStatus::PendingDelete,
                    Incoming => SyncStatus::PendingIncomingDelete,
                };
                self.db.set_status("r1", &Self::file(i), status).unwrap();
            }
        }

        /// One guard check; the count of the dialog if it opens.
        fn guard(&self, direction: DeleteDirection) -> Option<usize> {
            let total = self.db.count_tracked_files("r1").unwrap();
            hold_bulk_delete(&self.db, "r1", direction, total).unwrap()
        }

        /// What `confirm_bulk_delete` does.
        fn confirm(&self, direction: DeleteDirection) {
            self.db.confirm_shown_bulk_delete("r1", direction).unwrap();
            self.db.set_sync_root_paused("r1", false).unwrap();
        }

        fn restart(&mut self) {
            self.db = LocalDb::open(self.tmp.path().join("db.sqlite")).unwrap();
        }

        fn paused(&self) -> bool {
            self.db.get_sync_root("r1").unwrap().unwrap().paused
        }
    }

    #[test]
    fn a_confirmation_lasts_over_all_batches_and_a_restart() {
        let mut w = World::new();
        w.stage(Outgoing, 0..80);
        assert_eq!(w.guard(Outgoing), Some(80));
        assert!(w.paused());
        w.confirm(Outgoing);

        for batch in 0..8 {
            assert_eq!(w.guard(Outgoing), None, "batch {batch}");
            for i in batch * 10..(batch + 1) * 10 {
                w.db.delete_file_record("r1", &World::file(i)).unwrap();
            }
            if batch == 3 {
                w.restart();
            }
        }
        assert!(!w.paused());
    }

    #[test]
    fn a_later_wave_is_not_covered() {
        let w = World::new();
        w.stage(Outgoing, 0..60);
        assert_eq!(w.guard(Outgoing), Some(60));
        w.stage(Outgoing, 60..90); // noticed while the dialog was open
        w.confirm(Outgoing);

        // 30 new against 40 remaining files.
        assert_eq!(w.guard(Outgoing), Some(90), "the dialog names all that a confirmation will cover");
        assert!(w.paused());
    }

    #[test]
    fn a_confirmation_does_not_cover_the_same_path_deleted_again() {
        let w = World::new();
        w.stage(Outgoing, 0..60);
        w.guard(Outgoing);
        w.confirm(Outgoing);

        for i in 0..60 {
            w.db.set_status("r1", &World::file(i), SyncStatus::Synced).unwrap();
        }
        w.stage(Outgoing, 0..60);

        assert_eq!(w.guard(Outgoing), Some(60));
    }

    #[test]
    fn a_confirmed_folder_covers_its_content_until_it_stands_again() {
        let w = World::new();
        w.db.set_status("r1", "/d", SyncStatus::Disappeared).unwrap();
        w.db.set_status("r1", "/d", SyncStatus::PendingDelete).unwrap();
        assert_eq!(w.guard(Outgoing), Some(FILES + 1));
        w.confirm(Outgoing);
        assert_eq!(w.guard(Outgoing), None);
        // The events for the files arrive late.
        for i in 0..40 {
            w.db.mark_disappeared("r1", &World::file(i)).unwrap();
            w.db.set_status("r1", &World::file(i), SyncStatus::PendingDelete).unwrap();
        }
        assert_eq!(w.guard(Outgoing), None);

        for i in 0..40 {
            w.db.set_status("r1", &World::file(i), SyncStatus::Synced).unwrap();
        }
        w.db.set_status("r1", "/d", SyncStatus::Synced).unwrap();
        w.db.set_status("r1", "/d", SyncStatus::PendingDelete).unwrap();

        assert_eq!(w.guard(Outgoing), Some(FILES + 1));
    }

    #[test]
    fn a_dropped_or_renamed_folder_takes_the_confirmation_of_its_content_along() {
        for rename in [false, true] {
            let w = World::new();
            w.db.set_status("r1", "/d", SyncStatus::PendingDelete).unwrap();
            w.guard(Outgoing);
            w.confirm(Outgoing);
            if rename {
                w.db.rename_file("r1", "/d", "/e").unwrap();
                w.db.set_status("r1", "/e", SyncStatus::Synced).unwrap();
                w.db.set_status("r1", "/e", SyncStatus::PendingDelete).unwrap();
            } else {
                w.db.delete_file_record("r1", "/d").unwrap();
                w.db.upsert_dir("r1", "/d", SyncStatus::PendingDelete).unwrap();
            }
            assert_eq!(w.guard(Outgoing), Some(FILES + 1), "rename: {rename}");
        }
    }

    #[test]
    fn pausing_and_restoring_drop_the_confirmation() {
        for restore in [false, true] {
            let w = World::new();
            w.stage(Outgoing, 0..60);
            w.guard(Outgoing);
            w.confirm(Outgoing);
            if restore {
                crate::sync::commands::restore_deleted(&w.db, "r1").unwrap();
                // The same files, pulled back and deleted once more.
                for i in 0..60 {
                    w.db.upsert_file("r1", &World::file(i), 1, 1, b"h", SyncStatus::Synced, Some(b"h")).unwrap();
                }
                w.stage(Outgoing, 0..60);
            } else {
                w.db.pause_sync_root_by_user("r1").unwrap();
                assert!(w.paused());
            }
            assert_eq!(w.guard(Outgoing), Some(60), "restore: {restore}");
        }
    }

    #[test]
    fn an_incoming_confirmation_covers_only_what_was_shown() {
        let mut w = World::new();
        w.stage(Incoming, 0..40);
        assert_eq!(w.guard(Incoming), Some(40));
        w.confirm(Incoming);
        w.restart();
        assert_eq!(w.guard(Incoming), None);

        // The next page brings more: 30 of the 60 files not confirmed.
        w.stage(Incoming, 40..70);
        assert_eq!(w.guard(Incoming), Some(70));
        assert!(w.paused());
    }

    #[test]
    fn keep_paused_drops_an_incoming_confirmation() {
        let w = World::new();
        w.stage(Incoming, 0..60);
        w.guard(Incoming);
        w.confirm(Incoming);
        w.db.pause_sync_root_by_user("r1").unwrap();
        w.db.set_sync_root_paused("r1", false).unwrap();

        assert_eq!(w.guard(Incoming), Some(60));
    }

    /// Neither guard releases the other's wave, nor takes its confirmation
    /// away: two waves at once would otherwise ask for ever.
    #[test]
    fn the_two_directions_are_confirmed_separately() {
        let w = World::new();
        w.stage(Outgoing, 0..40);
        w.stage(Incoming, 40..90);
        assert!(w.guard(Outgoing).is_some());
        w.confirm(Outgoing);
        assert_eq!(w.guard(Incoming), Some(50));
        w.confirm(Incoming);

        assert_eq!(w.guard(Outgoing), None);
        assert_eq!(w.guard(Incoming), None);
    }

    /// A flag an older version left behind has no scope: it releases nothing.
    #[test]
    fn an_old_confirmation_flag_releases_nothing() {
        let mut w = World::new();
        w.stage(Incoming, 0..60);
        w.db.config_set("bulk_delete_confirmed_r1", "1").unwrap();
        w.db.config_set("bulk_delete_confirmed_incoming_r1", "1").unwrap();
        {
            let conn = w.db.conn.lock().unwrap();
            // Back to the schema of the version before.
            conn.execute_batch(
                "DROP TRIGGER delete_scope_status; DROP TRIGGER delete_scope_moved;
                 DROP TRIGGER delete_scope_folder_stays; DROP TRIGGER delete_scope_folder_dropped;
                 ALTER TABLE local_files DROP COLUMN delete_scope;
                 DELETE FROM schema_migrations WHERE version >= 24;",
            )
            .unwrap();
        }
        w.restart();

        assert_eq!(w.db.config_get("bulk_delete_confirmed_r1").unwrap(), None);
        assert_eq!(w.db.config_get("bulk_delete_confirmed_incoming_r1").unwrap(), None);
        assert_eq!(w.guard(Incoming), Some(60));
    }
}
