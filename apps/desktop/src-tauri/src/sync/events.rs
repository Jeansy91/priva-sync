//! Watcher event → pending-row staging.
//!
//! The watcher fires Modified/Deleted/Renamed events for files inside any sync
//! root. Methods here translate those into rows in `local_files` with the
//! appropriate `sync_status`, so the next sync cycle picks them up.

use crate::db::SyncStatus;
use std::path::Path;
use std::time::UNIX_EPOCH;
use anyhow::Result;
use tracing::{debug, error, info, warn};

use crate::db::{LocalDb, SyncRootEntry};
use crate::watcher::FileEvent;
use super::{
    SyncEngine, ServerRemoves, consume_server_initiated_remove, hash_file, should_attempt_server_move,
    should_mark_disappeared, root_accepts_local_mutations,
};
use super::local_fs::{LocalFs, SystemFs};
use super::moves;
use super::ignore::IgnoreMatcher;
use super::paths::{
    find_root, is_row_file, link_below, raw_relative_path, row_key, skip_linked,
    surviving_spelling,
};
use super::transfer_decide::{is_staged_for_upload, upload_is_settled};

/// Which staging function a watcher event routes to. Exists so `stage_event`
/// names the four cases once and `stage_one` owns the shared shape —
/// find the root, stage, report failure, enter the lane.
#[derive(Debug, Clone, Copy)]
enum StageKind { Upload, Delete, DirCreated }

impl std::fmt::Display for StageKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Upload     => "upload",
            Self::Delete     => "delete",
            Self::DirCreated => "dir-created",
        })
    }
}

impl SyncEngine {
    /// Top-level watcher entry point. Renames inside the same sync root attempt
    /// a server-side move first to preserve history; everything else falls
    /// through to plain staging + a sync nudge.
    pub(super) async fn handle_file_event(&self, roots: &[SyncRootEntry], event: FileEvent) {
        if let FileEvent::Renamed { ref from, ref to } = event {
            if let (Some(root_from), Some(root_to)) =
                (find_root(roots, from), find_root(roots, to))
            {
                // Read-only mounts never push a server-side move; the reconcile
                // cycle restores the server layout instead (ADR-0011).
                if root_from.id == root_to.id && !root_accepts_local_mutations(root_from) {
                    return;
                }
                if root_from.id == root_to.id {
                    match off_worker(|| record_rename(&self.db, &SystemFs, root_from, from, to)) {
                        Ok(RenameStep::Done) => {
                            self.sync_now.notify_one();
                            return;
                        }
                        Ok(RenameStep::StageTarget) => {
                            let kind = if to.is_dir() { StageKind::DirCreated } else { StageKind::Upload };
                            self.stage_one(roots, to, kind);
                            self.sync_now.notify_one();
                            return;
                        }
                        Ok(RenameStep::StageBoth) => {}
                        Err(e) => warn!("rename of '{}' not recorded: {e:#}", from.display()),
                    }
                }
            }
        }

        self.stage_event(roots, event);
        self.sync_now.notify_one();
    }

    /// Pure staging — writes pending status to DB without triggering a sync.
    /// Used both from `handle_file_event` and from the debounce drain.
    ///
    /// Everything staged here lands in the upload queue's priority lane
    /// (ADR-0059): these are changes the user just made on disk, and they must
    /// not queue behind the millions of rows a full walk may be staging in
    /// parallel (ADR-0056).
    pub(super) fn stage_event(&self, roots: &[SyncRootEntry], event: FileEvent) {
        match event {
            FileEvent::Modified(path)   => self.stage_one(roots, &path, StageKind::Upload),
            FileEvent::Deleted(path)    => self.stage_one(roots, &path, StageKind::Delete),
            FileEvent::DirCreated(path) => self.stage_one(roots, &path, StageKind::DirCreated),
            FileEvent::Renamed { from, to } => {
                self.stage_one(roots, &from, StageKind::Delete);
                self.stage_one(roots, &to,   StageKind::Upload);
            }
            // Nothing to stage: noted for the next debounced cycle, which
            // every caller asks for with `sync_now` (ADR-0096).
            FileEvent::Rescan => self.events_lost.store(true, std::sync::atomic::Ordering::Relaxed),
        }
    }

    /// Stage one path and, if that wrote a queued row, enter it into the
    /// priority lane. The single place where a watcher event becomes queue
    /// state, so "everything the watcher reports goes into the lane" is one
    /// line of code rather than an invariant spread over four match arms.
    fn stage_one(&self, roots: &[SyncRootEntry], path: &Path, kind: StageKind) {
        let Some(root) = find_root(roots, path) else { return };
        let staged = off_worker(|| match kind {
            StageKind::Upload     => stage_upload(&self.db, root, path),
            StageKind::Delete     => stage_delete(
                &self.db, &SystemFs, &self.server_initiated_removes, root, path,
            ),
            StageKind::DirCreated => stage_dir_created(&self.db, root, path),
        });
        match staged {
            Ok(Some(rel)) => self.enter_lane(&root.id, &rel),
            // Staging declined to write a row — an ignored path, a dehydrated
            // placeholder, content already matching the server, a file still
            // being written. Nothing to raise, and nothing wrong.
            Ok(None)      => {}
            Err(e) if vanished_before_staging(&e) => {
                debug!("stage {kind} skipped for '{}': gone again before it could be read", path.display());
            }
            Err(e)        => error!("stage {kind} failed for '{}': {e}", path.display()),
        }
    }

    /// Enter a freshly staged row into the upload queue's priority lane
    /// (ADR-0059) and, when that is a genuine arrival, tell any running upload
    /// batch that it now has something worth cutting itself short for.
    pub(super) fn enter_lane(&self, root_id: &str, rel: &str) {
        match self.db.set_priority(root_id, rel) {
            Ok(true)  => { self.lane_arrivals.fetch_add(1, std::sync::atomic::Ordering::Relaxed); }
            Ok(false) => {}
            Err(e)    => warn!("priority lane update failed for '{rel}': {e}"),
        }
    }
}

/// What is left to do for a rename inside one sync folder.
pub(super) enum RenameStep {
    Done,
    /// Only the destination has to be staged.
    StageTarget,
    /// Treat it as a removal and a new file.
    StageBoth,
}

/// Let the rows follow a rename the watcher saw as one.
pub(super) fn record_rename(
    db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, from: &Path, to: &Path,
) -> Result<RenameStep> {
    // What is checked here still holds when the move is recorded.
    let _gate = db.gate();
    let base = Path::new(&root.local_path);
    // To or behind a link: each side is judged on its own (ADR-0105).
    if link_below(base, to)?.is_some() {
        return Ok(RenameStep::StageBoth);
    }
    // A rename that only changed the normalisation: the row and the server
    // path stay as they are.
    if is_respelling(db, &root.id, base, from, to) {
        return Ok(RenameStep::StageTarget);
    }
    let Some((from_rel, to_rel)) = movable_rows(db, &root.id, base, from, to) else {
        return Ok(RenameStep::StageBoth);
    };
    // A source the server has moves there, unless the destination is a file it
    // has too (an overwrite). For anything else the upload never reached the
    // server or is mid-flight — a move would 404 and duplicate the file
    // (phantom re-appear after copy+rename).
    let source_known = should_attempt_server_move(db, &root.id, &from_rel)
        || db.list_rows_under(&root.id, &from_rel).is_ok_and(|r| !r.is_empty());
    let target_free = matches!(db.get_file(&root.id, &to_rel), Ok(None));
    // An event handled late may name a path another file has taken since.
    let other_file = db.get_file(&root.id, &from_rel)?.is_some_and(|row| {
        !row.is_dir
            && row.file_identity.as_deref().is_some_and(|own| {
                fs.can_locate() && fs.identity(to).is_ok_and(|current| current != own)
            })
    });
    if source_known && target_free && !other_file {
        // Journalled and sent by the next cycle (ADR-0101).
        if moves::apply_move(db, fs, root, &from_rel, &to_rel)? {
            return Ok(RenameStep::Done);
        }
    } else if !source_known {
        // Source was never confirmed synced, but its upload may already be on
        // the wire. Keep the from-row as `pending_delete` so a late upload
        // result is not persisted and the delete pass removes the orphan; the
        // destination is staged as a fresh upload.
        warn!(
            "rename '{from_rel}' → '{to_rel}': source not synced server-side — \
             skipping server move, staging destination as fresh upload"
        );
        db.mark_pending_delete(&root.id, &from_rel)?;
        return Ok(RenameStep::StageTarget);
    }
    Ok(RenameStep::StageBoth)
}

/// Staging reads the filesystem and may hash; let the runtime move other work
/// off this worker meanwhile.
fn off_worker<T>(work: impl FnOnce() -> T) -> T {
    use tokio::runtime::{Handle, RuntimeFlavor};
    if Handle::try_current().is_ok_and(|h| h.runtime_flavor() == RuntimeFlavor::MultiThread) {
        tokio::task::block_in_place(work)
    } else {
        work()
    }
}

/// Stage a local deletion — DB only, no network call. Skipped when the
/// entire sync-root directory is gone: that's not a per-file delete but a
/// folder removal, handled by the sync cycle's missing-root check.
///
/// Returns the staged row's root-relative path, or `None` for each of the
/// reasons this declines to stage. The caller needs those apart: only a
/// row that was actually written can enter the priority lane, and the
/// path it returns is the one this already computed.
///
/// A vanished path is not yet a deletion: the row is marked gone from it and
/// keeps everything the next cycle needs to tell a move apart (ADR-0101).
pub(super) fn stage_delete(
    db: &LocalDb, fs: &dyn LocalFs, removes: &ServerRemoves, root: &SyncRootEntry, path: &Path,
) -> Result<Option<String>> {
    // Read-only mounts never delete server-side; reconcile re-downloads
    // anything removed locally (ADR-0011).
    if !root_accepts_local_mutations(root) {
        return Ok(None);
    }
    if !Path::new(&root.local_path).is_dir() {
        return Ok(None);
    }
    let base = Path::new(&root.local_path);
    if skip_linked(db, fs, &root.id, base, path)? {
        return Ok(None);
    }
    let rel = row_key(db, &root.id, base, path)?;
    // The row's file is still there under another spelling: nothing was
    // deleted, at most its content changed hands.
    if let Some(other) = surviving_spelling(db, &root.id, base, &rel, path)? {
        return if other.is_file() { stage_upload_with(db, fs, root, &other) } else { Ok(None) };
    }
    // Global exclusions: an ignored path is never synced, so there is
    // no server-side copy to delete — drop the watcher delete event.
    if IgnoreMatcher::from_patterns(&db.get_ignore_patterns().unwrap_or_default())
        .is_ignored_db_path(&rel, false)
    {
        return Ok(None);
    }
    // Wenn reconcile die Datei gerade selbst entfernt hat (Server-Delete),
    // ist dies kein echter lokaler Löschwunsch — Watcher-Event ignorieren.
    // Noted under the server's spelling, which may be the exact one even
    // when the row, and with it the exact key, is already gone.
    let raw = raw_relative_path(base, path)?;
    if consume_server_initiated_remove(removes, &root.id, &rel)
        || (raw != rel && consume_server_initiated_remove(removes, &root.id, &raw))
    {
        info!("stage_delete: skip '{rel}' (server-initiated remove)");
        return Ok(None);
    }
    let row = db.get_file(&root.id, &rel)?;
    if row.is_none() {
        // A folder without a row of its own gets one, so that it is judged
        // (and counted by the bulk-delete guard) as the folder it is.
        if !db.list_rows_under(&root.id, &rel)?.is_empty() {
            db.upsert_dir(&root.id, &rel, SyncStatus::Disappeared)?;
            return Ok(Some(rel));
        }
        // Without a row there is nothing this client could be deleting; the
        // path may have been vacated by a move recorded before this event, or
        // have been a link (ADR-0105).
        return Ok(None);
    }
    // A row with a known identity might be the near side of a rename
    // (ADR-0063): don't tell the server anything yet, just mark it gone
    // from this path. The next sync cycle resolves it -- or, surviving a
    // cycle without a partner, falls back to `pending_delete` itself.
    if row.is_some() && (fs.can_locate() || should_mark_disappeared(db, &root.id, &rel)) {
        db.mark_disappeared(&root.id, &rel)?;
    } else {
        db.upsert_file(&root.id, &rel, 0, 0, &[], SyncStatus::PendingDelete, None)?;
    }
    Ok(Some(rel))
}

/// Whether `from` and `to` are two spellings of one row's name.
fn is_respelling(db: &LocalDb, root_id: &str, base: &Path, from: &Path, to: &Path) -> bool {
    matches!(
        (row_key(db, root_id, base, from), row_key(db, root_id, base, to)),
        (Ok(a), Ok(b)) if a == b
    )
}

/// The rows a rename from `from` to `to` moves, or `None` when it has to be
/// staged as a removal and a new file instead: the source row's file is still
/// there under another spelling, or the destination is a second spelling of an
/// existing name.
fn movable_rows(
    db: &LocalDb, root_id: &str, base: &Path, from: &Path, to: &Path,
) -> Option<(String, String)> {
    let from_rel = row_key(db, root_id, base, from).ok()?;
    let to_rel = row_key(db, root_id, base, to).ok()?;
    if !matches!(surviving_spelling(db, root_id, base, &from_rel, from), Ok(None))
        || !is_row_file(base, to, &to_rel)
    {
        return None;
    }
    Some((from_rel, to_rel))
}

/// Whether staging failed only because the file was removed between the
/// watcher's event and the read — a lock or scratch file that lives for
/// milliseconds. Nothing is lost: the removal arrives as its own event.
fn vanished_before_staging(e: &anyhow::Error) -> bool {
    e.chain().any(|cause| {
        cause.downcast_ref::<std::io::Error>()
            .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound)
    })
}

/// Stage a local file for upload — DB only, no network call.
/// Skips atomic-download temp files, our own conflict copies, dehydrated
/// placeholders, and content whose hash already matches the known
/// server-side hash.
///
/// A free function over `&LocalDb` (not a `SyncEngine` method) for the same
/// reason as [`stage_dir_created`]: it needs nothing else off the engine, and
/// this way its filter order — which decides what gets read off disk — is
/// unit-testable without constructing an `AppHandle` and an API client.
pub(super) fn stage_upload(db: &LocalDb, root: &SyncRootEntry, path: &Path) -> Result<Option<String>> {
    stage_upload_with(db, &SystemFs, root, path)
}

/// [`stage_upload`] against the given filesystem. A path without a row is
/// first checked for being the far side of a move (ADR-0101).
pub(super) fn stage_upload_with(
    db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, path: &Path,
) -> Result<Option<String>> {
    // Read-only mounts produce no pending uploads — a local edit on a
    // can_write=false mount is discarded by the next reconcile (ADR-0011).
    if !root_accepts_local_mutations(root) {
        return Ok(None);
    }
    if skip_linked(db, fs, &root.id, Path::new(&root.local_path), path)? {
        return Ok(None);
    }
    if path.extension().and_then(|e| e.to_str()) == Some("tmp") {
        return Ok(None);
    }
    if path.to_string_lossy().contains(".conflict.") {
        return Ok(None);
    }
    let base = Path::new(&root.local_path);
    let rel  = row_key(db, &root.id, base, path)?;
    // Global exclusions: never stage a matching file for upload.
    if IgnoreMatcher::from_patterns(&db.get_ignore_patterns().unwrap_or_default())
        .is_ignored_db_path(&rel, false)
    {
        return Ok(None);
    }
    let meta = path.metadata()?;
    // A folder reported as a rename's new name.
    if meta.is_dir() {
        return stage_dir_created_with(db, fs, root, path);
    }
    if !is_row_file(base, path, &rel) {
        return Ok(None);
    }
    let seen = moves::look(fs, path);
    if !moves::settle_occupant(db, fs, root, path, &rel)? {
        return Ok(None);
    }
    if moves::adopt(db, fs, root, path, &rel)? {
        return Ok(Some(rel));
    }
    // A dehydrated placeholder holds no local bytes, so there is nothing
    // to stage — and reading it to find that out would recall the whole
    // file over the network. Same guard as the walk's
    // `reconcile_one_file_entry` (walk.rs).
    if fs.is_dehydrated(path) {
        moves::claim(db, fs, root, path, &rel)?;
        return Ok(None);
    }
    let size = meta.len() as i64;
    let mtime = meta.modified()
        .unwrap_or(UNIX_EPOCH)
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;

    // Cheap fast-path before the expensive one, mirroring the walk: a row
    // already `synced` whose size and mtime still match cannot have
    // changed content, so it needs no hash. Ordering matters — the
    // hash-based check below used to run *after* `hash_file`, which meant
    // every watcher event paid a full read of the file even when the
    // answer was "nothing to do".
    if let Ok(Some(known)) = db.get_file(&root.id, &rel) {
        if known.sync_status == SyncStatus::Synced && known.size == size && known.mtime == mtime
            && !moves::is_other_file(fs, &known, path)
        {
            // Written to with size and time kept? Windows takes the mark away
            // then.
            if fs.lost_in_sync(path) {
                if let Err(e) = moves::mark_synced(db, fs, &root.id, path, &rel) {
                    tracing::debug!("cannot check '{rel}': {e:#}");
                }
                if db.get_file(&root.id, &rel)?.is_some_and(|r| r.sync_status == SyncStatus::Pending) {
                    return Ok(Some(rel));
                }
            }
            return Ok(None);
        }
        // Already staged and the file has moved on since — it is still being
        // written. The row already says "pending", so nothing is learned by
        // hashing a fragment that the next write invalidates; a copy of a large
        // file emits write events throughout, and hashing on each of them reads
        // the growing file over and over. Refresh only the two fields the
        // settle check in `process_uploads` compares against.
        if is_staged_for_upload(&known.sync_status)
            && !upload_is_settled(known.size, known.mtime, size, mtime)
        {
            db.set_staged_metadata(&root.id, &rel, size, mtime)?;
            // Still a queued live change, so it still belongs in the lane —
            // a file the walk staged first would otherwise stay in the bulk
            // queue for the whole copy. Re-entering an already-raised row is
            // a no-op that reports no arrival, so this cannot make a running
            // batch preempt itself on every write event.
            return Ok(Some(rel));
        }
        // Queued with exactly these bytes: the row already describes the file,
        // so this event is no content change. It is typically our own doing --
        // `upload_one` converts the file to a placeholder and marks it syncing
        // right before uploading, which the watcher reports as a change. Going
        // on would re-read the whole file, re-upsert the row and raise the
        // lane, so every upload would preempt its own batch (ADR-0091).
        // Limited to `pending`: failed/deferred rows keep their old handling.
        // Caveat: mtime has whole-second resolution, so a same-size edit within
        // the same second as staging is not seen here; it only loses the lane
        // boost, because the upload pre-pass in `process_uploads` re-hashes
        // before sending.
        if known.sync_status == SyncStatus::Pending
            && upload_is_settled(known.size, known.mtime, size, mtime)
        {
            return Ok(None);
        }
    }

    let hash = hash_file(path)?;

    let _gate = db.gate();
    // Another file by now than the one judged and read: its own event follows.
    if moves::look(fs, path) != seen {
        return Ok(None);
    }
    // Re-read rather than reuse the row above: hashing a large file takes
    // long enough for a download to have landed meanwhile, and that write
    // is exactly what this check is meant to notice.
    if let Ok(Some(known)) = db.get_file(&root.id, &rel) {
        if known.server_hash.as_deref() == Some(hash.as_slice()) {
            // The same bytes in a new file: the row is that one now.
            if let Some(identity) = seen.as_ref().and_then(|s| s.identity()) {
                if known.file_identity.as_deref().is_some_and(|own| own != identity) {
                    moves::take_identity(db, fs, &root.id, &rel, path, identity)?;
                }
            }
            // Back before its deletion was sent. Where files can be located,
            // the next resolve pass judges that (ADR-0101).
            if !fs.can_locate()
                && matches!(known.sync_status, SyncStatus::PendingDelete | SyncStatus::Disappeared)
            {
                db.set_status(&root.id, &rel, SyncStatus::Synced)?;
            }
            return Ok(None);
        }
    }

    db.upsert_file(&root.id, &rel, size, mtime, &hash, SyncStatus::Pending, None)?;
    // Lazily fill the identity that later lets a disappeared row be
    // recognised as this file's move source (ADR-0063). Best-effort: a
    // filesystem that gives none just leaves today's behaviour in place.
    // The identity of the file judged and hashed, not one read afresh.
    if let Some(identity) = seen.as_ref().and_then(|s| s.identity()) {
        let _ = moves::take_identity(db, fs, &root.id, &rel, path, identity);
    }
    Ok(Some(rel))
}

/// Stage a newly created, currently-empty directory — DB only, no network
/// call. Only truly empty directories get an explicit row: one with content
/// syncs implicitly via its files' own upload events, mirroring
/// `reconcile_local`'s dir-pass (mod.rs) and closing the watcher-side gap
/// that pass covered alone before ADR-0037 made the periodic walk rare.
///
/// A free function (not a `SyncEngine` method) taking `&LocalDb` directly,
/// like `reconcile_local_inner` (sync/walk.rs) / `adopt_server_files`
/// (mod.rs) — so it's unit-testable without constructing a full
/// `SyncEngine` (AppHandle, API client, …), which nothing in this crate's
/// test suite does today.
pub(super) fn stage_dir_created(db: &LocalDb, root: &SyncRootEntry, path: &Path) -> Result<Option<String>> {
    stage_dir_created_with(db, &SystemFs, root, path)
}

pub(super) fn stage_dir_created_with(
    db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, path: &Path,
) -> Result<Option<String>> {
    if !root_accepts_local_mutations(root) {
        return Ok(None);
    }
    let base = Path::new(&root.local_path);
    if skip_linked(db, fs, &root.id, base, path)? {
        return Ok(None);
    }
    let rel = row_key(db, &root.id, base, path)?;
    // Global exclusions: never stage a matching directory for upload.
    if IgnoreMatcher::from_patterns(&db.get_ignore_patterns().unwrap_or_default())
        .is_ignored_db_path(&rel, true)
    {
        return Ok(None);
    }
    // A renamed folder, empty or not.
    if moves::adopt(db, fs, root, path, &rel)? {
        return Ok(Some(rel));
    }
    let is_empty = std::fs::read_dir(path)
        .map(|mut entries| entries.next().is_none())
        .unwrap_or(false);
    if !is_row_file(base, path, &rel) {
        return Ok(None);
    }
    if !is_empty {
        // Without a row of its own this may be a folder that arrived whole,
        // renamed or moved in: nothing else would report what it holds.
        if db.get_file(&root.id, &rel)?.is_none() {
            stage_contents(db, fs, root, path);
        }
        return Ok(None);
    }
    // A directory the pull side just created is already known — staging it
    // would push it straight back to the server it came from. The walk
    // (`reconcile_directory`) has always made this check; the watcher path
    // did not, so every server-side directory arrived, fired DirCreated
    // while still empty, and went out again as a `create_directory` upload.
    // Those uploads are also what made a pure download cycle's toast read
    // "hochgeladen".
    if let Ok(Some(known)) = db.get_file(&root.id, &rel) {
        if known.is_dir && matches!(known.sync_status, SyncStatus::Synced | SyncStatus::Pending) {
            return Ok(None);
        }
    }
    db.upsert_dir(&root.id, &rel, SyncStatus::Pending)?;
    // Lazily fill the identity that later lets a disappeared directory row
    // be recognised as this folder's move source (ADR-0063).
    if let Ok(identity) = crate::identity::read(path) {
        let _ = moves::take_identity(db, fs, &root.id, &rel, path, &identity);
    }
    Ok(Some(rel))
}

/// Stage everything in `dir` as if each entry had been reported.
fn stage_contents(db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = entries.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let Ok(kind) = entry.file_type() else { continue };
        let path = entry.path();
        let staged = if kind.is_dir() {
            stage_dir_created_with(db, fs, root, &path)
        } else if kind.is_file() {
            stage_upload_with(db, fs, root, &path)
        } else {
            continue;
        };
        match staged {
            Ok(_) => {}
            Err(e) if vanished_before_staging(&e) => {}
            Err(e) => warn!("cannot stage '{}': {e:#}", path.display()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{sync_root, temp_dir};

    // A file that is gone again before staging reads it is not a
    // failure. The watcher reports its removal on its own. The name must not
    // match a default ignore pattern (e.g. `*.kil`, `*.ldb`): ignored paths
    // return early with `Ok(None)` before the file is ever touched.
    #[test]
    fn a_file_removed_before_staging_counts_as_vanished_not_failed() {
        let tmp = temp_dir();
        let db = crate::db::LocalDb::open(tmp.path().join("db.sqlite")).unwrap();
        let root = test_root(tmp.path());

        let err = stage_upload(&db, &root, &tmp.path().join("gone.dat"))
            .expect_err("nothing to read");
        assert!(vanished_before_staging(&err), "{err:#}");

        let denied = anyhow::Error::new(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
        assert!(!vanished_before_staging(&denied), "only a vanished file is benign");
    }

    // An attribute/placeholder event on a file that is already queued with the
    // same size and mtime must not re-stage it or raise the lane (ADR-0091);
    // a real change must still go through.
    #[test]
    fn an_unchanged_queued_file_is_not_restaged() {
        let tmp = temp_dir();
        let db = crate::db::LocalDb::open(tmp.path().join("db.sqlite")).unwrap();
        let root = test_root(tmp.path());
        let file = tmp.path().join("queued.dat");
        std::fs::write(&file, b"one").unwrap();

        assert!(stage_upload(&db, &root, &file).unwrap().is_some(), "first sight stages");
        assert!(
            stage_upload(&db, &root, &file).unwrap().is_none(),
            "same bytes, still queued: nothing to do",
        );

        std::fs::write(&file, b"longer content").unwrap();
        assert!(
            stage_upload(&db, &root, &file).unwrap().is_some(),
            "a size change is a live change again",
        );
    }

    fn test_root(local_path: &Path) -> SyncRootEntry {
        sync_root("root-1", local_path)
    }

    #[test]
    fn stages_an_empty_directory_as_pending() {
        let tmp = temp_dir();
        let db = crate::db::LocalDb::open(tmp.path().join("db.sqlite")).unwrap();
        let root = test_root(tmp.path());
        db.upsert_sync_root(
            &root.id, &root.name, &root.local_path,
            &root.server_root_id, &root.download_mode, root.read_only, &root.kind,
        ).unwrap();

        let dir = tmp.path().join("empty-sub");
        std::fs::create_dir_all(&dir).unwrap();

        stage_dir_created(&db, &root, &dir).expect("stage_dir_created ok");

        let rec = db.get_file(&root.id, "/empty-sub").unwrap().expect("db row");
        assert!(rec.is_dir, "row must be marked is_dir");
        assert_eq!(rec.sync_status, SyncStatus::Pending);
    }

    /// A directory that already has content by the time we look must NOT get
    /// an explicit row — it syncs implicitly via its files' own events, and a
    /// redundant dir row would duplicate what reconcile_local's dir-pass
    /// already deliberately excludes for non-empty directories.
    #[test]
    fn skips_a_directory_that_already_has_content() {
        let tmp = temp_dir();
        let db = crate::db::LocalDb::open(tmp.path().join("db.sqlite")).unwrap();
        let root = test_root(tmp.path());
        db.upsert_sync_root(
            &root.id, &root.name, &root.local_path,
            &root.server_root_id, &root.download_mode, root.read_only, &root.kind,
        ).unwrap();

        let dir = tmp.path().join("filled-sub");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), b"x").unwrap();

        stage_dir_created(&db, &root, &dir).expect("stage_dir_created ok");

        assert!(db.get_file(&root.id, "/filled-sub").unwrap().is_none(),
            "a non-empty directory must not get an explicit row");
    }

    /// Regression: the pull side creates a server-side directory locally and
    /// records it as `synced`; the watcher then fires DirCreated for that same
    /// directory while it is still empty. Staging it would push it straight
    /// back to the server it just came from — and those spurious
    /// `create_directory` uploads are what made a pure download cycle's OS
    /// notification read "hochgeladen".
    #[test]
    fn skips_a_directory_the_pull_side_already_recorded() {
        let tmp = temp_dir();
        let db = crate::db::LocalDb::open(tmp.path().join("db.sqlite")).unwrap();
        let root = test_root(tmp.path());
        db.upsert_sync_root(
            &root.id, &root.name, &root.local_path,
            &root.server_root_id, &root.download_mode, root.read_only, &root.kind,
        ).unwrap();

        let dir = tmp.path().join("from-server");
        std::fs::create_dir_all(&dir).unwrap();
        db.upsert_dir(&root.id, "/from-server", SyncStatus::Synced).unwrap();

        stage_dir_created(&db, &root, &dir).expect("stage_dir_created ok");

        let rec = db.get_file(&root.id, "/from-server").unwrap().expect("db row");
        assert_eq!(rec.sync_status, SyncStatus::Synced,
            "a directory already known as synced must not be re-staged for upload");
    }

    /// A dir already queued for upload stays queued — re-staging it would
    /// only churn the row, and the guard must not accidentally clear it.
    #[test]
    fn leaves_an_already_pending_directory_alone() {
        let tmp = temp_dir();
        let db = crate::db::LocalDb::open(tmp.path().join("db.sqlite")).unwrap();
        let root = test_root(tmp.path());
        db.upsert_sync_root(
            &root.id, &root.name, &root.local_path,
            &root.server_root_id, &root.download_mode, root.read_only, &root.kind,
        ).unwrap();

        let dir = tmp.path().join("queued");
        std::fs::create_dir_all(&dir).unwrap();
        db.upsert_dir(&root.id, "/queued", SyncStatus::Pending).unwrap();

        stage_dir_created(&db, &root, &dir).expect("stage_dir_created ok");

        let rec = db.get_file(&root.id, "/queued").unwrap().expect("db row");
        assert_eq!(rec.sync_status, SyncStatus::Pending);
        assert!(rec.is_dir);
    }

    /// A renamed folder's `To` half needs its OS identity on record before
    /// the next cycle's join can recognise it (ADR-0063), the same as a
    /// freshly staged file.
    #[test]
    fn stages_an_empty_directory_with_its_identity() {
        let tmp = temp_dir();
        let db = crate::db::LocalDb::open(tmp.path().join("db.sqlite")).unwrap();
        let root = test_root(tmp.path());
        db.upsert_sync_root(
            &root.id, &root.name, &root.local_path,
            &root.server_root_id, &root.download_mode, root.read_only, &root.kind,
        ).unwrap();

        let dir = tmp.path().join("empty-sub");
        std::fs::create_dir_all(&dir).unwrap();

        stage_dir_created(&db, &root, &dir).expect("stage_dir_created ok");

        let rec = db.get_file(&root.id, "/empty-sub").unwrap().expect("db row");
        assert_eq!(rec.file_identity, Some(crate::identity::read(&dir).unwrap()));
    }

    #[test]
    fn read_only_mount_never_stages_a_dir() {
        let tmp = temp_dir();
        let db = crate::db::LocalDb::open(tmp.path().join("db.sqlite")).unwrap();
        let mut root = test_root(tmp.path());
        root.read_only = true;
        root.kind = crate::db::ROOT_KIND_MOUNT.to_string();
        db.upsert_sync_root(
            &root.id, &root.name, &root.local_path,
            &root.server_root_id, &root.download_mode, root.read_only, &root.kind,
        ).unwrap();

        let dir = tmp.path().join("sub");
        std::fs::create_dir_all(&dir).unwrap();

        stage_dir_created(&db, &root, &dir).expect("stage_dir_created ok");

        assert!(db.get_file(&root.id, "/sub").unwrap().is_none());
    }
    /// The whole point of the reordering: a row that is already `synced` and
    /// whose size + mtime are unchanged must be answered from the DB alone.
    /// The on-disk bytes here deliberately do NOT match the recorded hash --
    /// if the function still hashed the file first, it would see a mismatch
    /// and stage an upload. Staying `synced` is the proof that it did not
    /// read the file, which on Windows is what keeps a dehydrated
    /// placeholder from being recalled over the network.
    #[test]
    fn a_synced_row_with_unchanged_size_and_mtime_is_answered_without_hashing() {
        let tmp = temp_dir();
        let db = crate::db::LocalDb::open(tmp.path().join("db.sqlite")).unwrap();
        let root = test_root(tmp.path());
        db.upsert_sync_root(
            &root.id, &root.name, &root.local_path,
            &root.server_root_id, &root.download_mode, root.read_only, &root.kind,
        ).unwrap();

        let file = tmp.path().join("a.txt");
        std::fs::write(&file, b"on-disk bytes").unwrap();
        let meta  = file.metadata().unwrap();
        let mtime = meta.modified().unwrap()
            .duration_since(UNIX_EPOCH).unwrap().as_secs() as i64;

        db.upsert_file(
            &root.id, "/a.txt", meta.len() as i64, mtime,
            b"not-the-real-hash", SyncStatus::Synced, Some(b"not-the-real-hash"),
        ).unwrap();

        stage_upload(&db, &root, &file).expect("stage_upload ok");

        assert_eq!(
            db.get_file(&root.id, "/a.txt").unwrap().unwrap().sync_status,
            SyncStatus::Synced,
            "the size/mtime fast-path must short-circuit before the hash",
        );
    }

    /// A changed file still has to be staged -- the fast-path must not
    /// swallow real edits. mtime is forced apart from the recorded one so the
    /// check cannot pass by coincidence on a fast filesystem.
    #[test]
    fn a_file_whose_size_changed_is_staged_as_pending() {
        let tmp = temp_dir();
        let db = crate::db::LocalDb::open(tmp.path().join("db.sqlite")).unwrap();
        let root = test_root(tmp.path());
        db.upsert_sync_root(
            &root.id, &root.name, &root.local_path,
            &root.server_root_id, &root.download_mode, root.read_only, &root.kind,
        ).unwrap();

        let file = tmp.path().join("b.txt");
        std::fs::write(&file, b"much longer content than before").unwrap();
        db.upsert_file(&root.id, "/b.txt", 3, 0, b"old", SyncStatus::Synced, Some(b"old")).unwrap();

        stage_upload(&db, &root, &file).expect("stage_upload ok");

        let rec = db.get_file(&root.id, "/b.txt").unwrap().unwrap();
        assert_eq!(rec.sync_status, SyncStatus::Pending);
        assert_eq!(rec.size, "much longer content than before".len() as i64);
    }

    /// Content reverted to exactly what the server holds: size/mtime differ,
    /// so the fast-path does not fire, but the hash comparison behind it
    /// still recognises there is nothing to upload.
    #[test]
    fn content_matching_the_server_hash_is_not_staged() {
        let tmp = temp_dir();
        let db = crate::db::LocalDb::open(tmp.path().join("db.sqlite")).unwrap();
        let root = test_root(tmp.path());
        db.upsert_sync_root(
            &root.id, &root.name, &root.local_path,
            &root.server_root_id, &root.download_mode, root.read_only, &root.kind,
        ).unwrap();

        let file = tmp.path().join("c.txt");
        std::fs::write(&file, b"server content").unwrap();
        let server_hash = super::super::hash_file(&file).unwrap();
        db.upsert_file(&root.id, "/c.txt", 1, 1, &server_hash, SyncStatus::Synced, Some(&server_hash)).unwrap();

        stage_upload(&db, &root, &file).expect("stage_upload ok");

        assert_eq!(
            db.get_file(&root.id, "/c.txt").unwrap().unwrap().sync_status,
            SyncStatus::Synced,
            "matching the server hash must not queue an upload",
        );
    }

    #[test]
    fn read_only_mount_never_stages_a_file() {
        let tmp = temp_dir();
        let db = crate::db::LocalDb::open(tmp.path().join("db.sqlite")).unwrap();
        let mut root = test_root(tmp.path());
        root.read_only = true;
        root.kind = crate::db::ROOT_KIND_MOUNT.to_string();
        db.upsert_sync_root(
            &root.id, &root.name, &root.local_path,
            &root.server_root_id, &root.download_mode, root.read_only, &root.kind,
        ).unwrap();

        let file = tmp.path().join("d.txt");
        std::fs::write(&file, b"x").unwrap();

        stage_upload(&db, &root, &file).expect("stage_upload ok");

        assert!(db.get_file(&root.id, "/d.txt").unwrap().is_none());
    }

    /// A file that is still being copied in emits a write event per burst.
    /// The row is already pending, so the only thing worth recording is the
    /// new size/mtime — re-reading the growing file to hash a fragment that
    /// the next write invalidates is pure waste.
    #[test]
    fn a_pending_file_that_grew_is_refreshed_without_rehashing() {
        let tmp = temp_dir();
        let db = crate::db::LocalDb::open(tmp.path().join("db.sqlite")).unwrap();
        let root = test_root(tmp.path());
        db.upsert_sync_root(
            &root.id, &root.name, &root.local_path,
            &root.server_root_id, &root.download_mode, root.read_only, &root.kind,
        ).unwrap();

        let file = tmp.path().join("big.bin");
        std::fs::write(&file, b"partial").unwrap();
        stage_upload(&db, &root, &file).expect("stage_upload ok");

        let staged = db.get_file(&root.id, "/big.bin").unwrap().expect("db row");
        assert_eq!(staged.sync_status, SyncStatus::Pending);

        std::fs::write(&file, b"partial-plus-a-lot-more").unwrap();
        stage_upload(&db, &root, &file).expect("stage_upload ok");

        let grown = db.get_file(&root.id, "/big.bin").unwrap().expect("db row");
        assert_eq!(grown.sync_status, SyncStatus::Pending);
        assert_eq!(grown.size, 23, "size must track the file so the settle check can compare");
        assert!(grown.content_hash.is_empty(),
            "not re-hashed, and the outdated hash is gone — the upload path re-hashes");
    }

    /// The plain case must keep its fast path: a first sighting stages a real
    /// hash, so a file that lands in one write is ready to upload immediately.
    #[test]
    fn a_first_sighting_stages_the_real_hash() {
        let tmp = temp_dir();
        let db = crate::db::LocalDb::open(tmp.path().join("db.sqlite")).unwrap();
        let root = test_root(tmp.path());
        db.upsert_sync_root(
            &root.id, &root.name, &root.local_path,
            &root.server_root_id, &root.download_mode, root.read_only, &root.kind,
        ).unwrap();

        let file = tmp.path().join("small.txt");
        std::fs::write(&file, b"done").unwrap();
        stage_upload(&db, &root, &file).expect("stage_upload ok");

        let rec = db.get_file(&root.id, "/small.txt").unwrap().expect("db row");
        assert_eq!(rec.sync_status, SyncStatus::Pending);
        assert_eq!(rec.content_hash, blake3::hash(b"done").as_bytes().to_vec());
    }

    /// The join a later sync cycle runs (ADR-0063) needs a freshly staged
    /// path to carry its OS file identity, so a disappeared row can be
    /// matched against it. Staging is the "touch" that fills it in.
    #[test]
    fn a_first_sighting_records_the_files_identity() {
        let tmp = temp_dir();
        let db = crate::db::LocalDb::open(tmp.path().join("db.sqlite")).unwrap();
        let root = test_root(tmp.path());
        db.upsert_sync_root(
            &root.id, &root.name, &root.local_path,
            &root.server_root_id, &root.download_mode, root.read_only, &root.kind,
        ).unwrap();

        let file = tmp.path().join("small.txt");
        std::fs::write(&file, b"done").unwrap();
        stage_upload(&db, &root, &file).expect("stage_upload ok");

        let rec = db.get_file(&root.id, "/small.txt").unwrap().expect("db row");
        assert_eq!(rec.file_identity, Some(crate::identity::read(&file).unwrap()));
    }

    #[test]
    fn a_normalisation_rename_is_not_a_move_or_a_deletion() {
        let tmp = temp_dir();
        let db = crate::db::LocalDb::open(tmp.path().join("db.sqlite")).unwrap();
        let root = sync_root("root-1", tmp.path());
        let nfd = tmp.path().join("cafe\u{0301}.dat");
        let nfc = tmp.path().join("caf\u{00E9}.dat");
        std::fs::write(&nfd, b"x").unwrap();
        assert!(stage_upload(&db, &root, &nfd).unwrap().is_some());

        for (from, to) in [(&nfd, &nfc), (&nfc, &nfd)] {
            std::fs::rename(from, to).unwrap();
            assert!(is_respelling(&db, &root.id, tmp.path(), from, to));
            assert_eq!(
                surviving_spelling(&db, &root.id, tmp.path(), "/caf\u{00E9}.dat", from).unwrap(),
                Some(to.clone()),
                "the removal half must not count as a deletion",
            );
        }
    }

    #[test]
    fn a_second_spelling_is_neither_staged_nor_moved() {
        let tmp = temp_dir();
        let db = crate::db::LocalDb::open(tmp.path().join("db.sqlite")).unwrap();
        let root = sync_root("root-1", tmp.path());
        let nfc = tmp.path().join("caf\u{00E9}.dat");
        let nfd = tmp.path().join("cafe\u{0301}.dat");
        std::fs::write(&nfc, b"nfc").unwrap();
        std::fs::write(&nfd, b"decomposed").unwrap();

        assert!(stage_upload(&db, &root, &nfc).unwrap().is_some());
        assert!(stage_upload(&db, &root, &nfd).unwrap().is_none());
        assert_eq!(db.get_file(&root.id, "/caf\u{00E9}.dat").unwrap().unwrap().size, 3);

        // Renaming the second spelling away must not move the first one's row.
        let other = tmp.path().join("other.dat");
        std::fs::rename(&nfd, &other).unwrap();
        assert_eq!(movable_rows(&db, &root.id, tmp.path(), &nfd, &other), None);
    }
}
