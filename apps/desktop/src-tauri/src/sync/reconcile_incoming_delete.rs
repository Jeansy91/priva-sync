//! Inbound bulk-delete guard: stage real server-initiated deletions
//! instead of applying them immediately, so a whole pull cycle's true delete
//! count is known — durable, in `local_files.sync_status` — before any of it
//! touches disk. Mirrors the outbound guard's own property (`count_pending_deletes`
//! in `db/files.rs`), and follows the same pure-decision/thin-executor split as
//! `reconcile_decide.rs` (ADR-0024), one boundary further out: everything here
//! that can be pure is pure and unit-tested without a `SyncEngine`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use anyhow::Result;
use tracing::warn;
use crate::api::{AuthedApi, PrefixMoveEvent, ServerFileEntry};
use crate::db::{LocalDb, SyncRootEntry, SyncStatus};
use super::download::is_staging_name;
use super::ignore::{is_system_junk, IgnoreMatcher};
use super::local_fs::LocalFs;
use super::moves::{self, has_local_change, read_unheld, Read};
use super::retry_decide::{decide_retry_outcome, RetryOutcome};
use super::RETRY_STAT_BATCH_SIZE;
use super::{mark_server_initiated_remove, remove_local_entry, ServerRemoves};
use super::paths::{
    canonicalize_server_path, make_conflict_path, resolve_row_path, row_key, skip_linked_rel,
};
use super::transfer::bulk_delete_should_trigger;

/// What a pull cycle should do about its currently-staged
/// `pending_incoming_delete` rows, checked after every page: mirrors
/// the outbound guard's own decision (same `bulk_delete_should_trigger`
/// math, reused not duplicated — the guard is direction-agnostic), plus the
/// one-shot confirmation flag that lets a paused wave through exactly once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum IncomingBulkDeleteDecision {
    /// Under the threshold, or the user already confirmed this wave — keep
    /// paging/applying normally.
    Proceed,
    /// Over the threshold and not yet confirmed — stop paging, pause the
    /// root, leave everything staged (nothing applied).
    Pause,
}

/// Whether the currently-staged count alone is suspicious enough to ask —
/// independent of whether the user has already confirmed it. Split out so
/// the caller can check this before deciding whether it even needs to read
/// (and thereby consume) the one-shot confirm flag.
pub(super) fn incoming_wave_looks_suspicious(pending_count: usize, total_tracked: usize) -> bool {
    pending_count > 0 && bulk_delete_should_trigger(pending_count, total_tracked)
}

pub(super) fn decide_incoming_bulk_delete(
    pending_count: usize, total_tracked: usize, already_confirmed: bool,
) -> IncomingBulkDeleteDecision {
    if incoming_wave_looks_suspicious(pending_count, total_tracked) && !already_confirmed {
        IncomingBulkDeleteDecision::Pause
    } else {
        IncomingBulkDeleteDecision::Proceed
    }
}

/// Result of [`flush_incoming_deletes`]: every path actually removed (the
/// caller records one transfer-history entry per path, same granularity the
/// old immediate-apply code gave), and every never-uploaded local file a
/// staged directory's removal rescued on the way — the caller (which owns
/// the `AppHandle`) turns each into the same `sync_conflict` notification
/// `apply_server_change` always emitted for this case, now from the flush
/// side instead of the stage side.
pub(super) struct FlushOutcome {
    pub applied_paths: Vec<String>,
    pub rescued:        Vec<(String, PathBuf)>,
}

/// What the feed of one pull cycle says the server has put somewhere, and at
/// which seq. A tombstone older than that is about something gone since.
///
/// This, not the check at the end of the cycle, is what keeps a moved file: an
/// older server answers that check with any row of the path, a tombstone
/// included.
#[derive(Default)]
pub(super) struct Taken {
    /// Paths with a live entry, and the folders above them.
    paths: HashMap<String, i64>,
    /// Destinations of folder moves; their content gets no entry of its own.
    moved: Vec<(String, i64)>,
}

impl Taken {
    /// Record a page and call off the deletes it makes obsolete, whatever
    /// happens to the entries afterwards.
    pub(super) fn note(
        &mut self,
        db:      &LocalDb,
        root_id: &str,
        changes: &[ServerFileEntry],
        moves:   &[PrefixMoveEvent],
    ) -> Result<()> {
        for entry in changes.iter().filter(|e| !e.is_deleted) {
            let Some(path) = canonicalize_server_path(&entry.path) else { continue };
            db.unstage_incoming_delete(root_id, &path, false)?;
            let mut at = path.as_str();
            while !at.is_empty() {
                let seq = self.paths.entry(at.to_string()).or_insert(entry.seq);
                *seq = entry.seq.max(*seq);
                at = at.rsplit_once('/').map_or("", |(parent, _)| parent);
            }
        }
        for event in moves {
            let Some(path) = canonicalize_server_path(&event.new_prefix) else { continue };
            db.unstage_incoming_delete(root_id, &path, true)?;
            self.moved.push((path, event.seq));
        }
        Ok(())
    }

    /// Whether something came to `path` after `seq`.
    pub(super) fn after(&self, path: &str, seq: i64) -> bool {
        self.paths.get(path).is_some_and(|s| *s > seq)
            || self.moved.iter().any(|(prefix, s)| {
                *s > seq && path.strip_prefix(prefix.as_str()).is_some_and(|r| r.is_empty() || r.starts_with('/'))
            })
    }
}

/// The end of a pull cycle: ask the server once more about every staged path,
/// in batches, and flush only what has nothing live there. A tombstone says
/// what was at a path at some point; a move, a replace or a swap may have put a
/// file there since, locally or on the server, whatever order the feed had it
/// in. Returns the server's entries for the paths that are taken again, which
/// the caller applies like any other change.
///
/// A failed request leaves everything staged for the next cycle.
pub(super) async fn settle_incoming_deletes(
    db:      &LocalDb,
    fs:      &dyn LocalFs,
    api:     &AuthedApi,
    removes: &ServerRemoves,
    root:    &SyncRootEntry,
) -> Result<(FlushOutcome, Vec<ServerFileEntry>)> {
    let staged: Vec<String> = db
        .list_pending_incoming_deletes(&root.id)?
        .into_iter()
        .map(|r| r.path)
        // Never a path the flush refuses anyway.
        .filter(|p| canonicalize_server_path(p).as_deref() == Some(p.as_str()))
        .collect();
    let mut live = Vec::new();
    for paths in staged.chunks(RETRY_STAT_BATCH_SIZE) {
        let stats = api
            .call_client(|c| async move {
                c.read().await.stat_files(&root.server_root_id, root.is_mount(), paths).await
            })
            .await?;
        for stat in stats.iter().filter(|s| !s.is_deleted) {
            if let RetryOutcome::Apply(entry) = decide_retry_outcome(stat) {
                db.set_status(&root.id, &entry.path, SyncStatus::Synced)?;
                live.push(entry);
            }
        }
    }
    let outcome = flush_incoming_deletes(db, fs, removes, &root.id, Path::new(&root.local_path))?;
    Ok((outcome, live))
}

/// Apply-all half of the guard, once a pull cycle either clears the
/// threshold or the user confirms: for every row staged as
/// `pending_incoming_delete`, suppress the watcher immediately before the
/// real unlink (not at staging time — the gap between staging and this call
/// can be arbitrarily long, e.g. waiting on user confirmation, and the
/// suppression TTL is only 30s), then remove the entry and its DB row. Nothing
/// the server never had goes with it: an edited file stays and is uploaded as
/// new, and out of a staged directory (its removal is recursive) such files are
/// copied aside first.
fn flush_incoming_deletes(
    db:         &LocalDb,
    fs:         &dyn LocalFs,
    removes:    &ServerRemoves,
    root_id:    &str,
    local_path: &Path,
) -> Result<FlushOutcome> {
    let reads = read_doubtful(db, fs, root_id, local_path)?;
    let matcher = IgnoreMatcher::from_patterns(&db.get_ignore_patterns().unwrap_or_default());
    // No local move comes up while these are removed.
    let _gate = db.gate();
    let staged = db.list_pending_incoming_deletes(root_id)?;
    let mut outcome = FlushOutcome { applied_paths: Vec::new(), rescued: Vec::new() };
    let held = moves::held_paths(db, root_id)?;
    for row in staged {
        // A row addressing the root (or spelled non-canonically) must never
        // reach `remove_local_entry`: it would resolve to the whole sync
        // folder. Drop the row, leave the disk alone.
        if canonicalize_server_path(&row.path).as_deref() != Some(row.path.as_str()) {
            db.delete_file_record(root_id, &row.path)?;
            continue;
        }
        // A local move not yet sent brought something here (or into this
        // folder): wait until the server has it.
        let under = |a: &str, b: &str| a == b || a.strip_prefix(b).is_some_and(|r| r.starts_with('/'));
        if held.iter().any(|h| under(&row.path, h) || under(h, &row.path)) {
            continue;
        }
        // Nothing is removed through a link, and its rows are let go
        // (ADR-0105).
        if skip_linked_rel(db, fs, root_id, local_path, &row.path)? {
            continue;
        }
        // An unresolvable path leaves the row staged for the next pull.
        let abs = match resolve_row_path(db, root_id, local_path, &row.path) {
            Ok(abs) => abs,
            Err(e) => {
                warn!("incoming delete of '{}': cannot resolve: {e}", row.path);
                continue;
            }
        };
        // Another file has taken the row's path: the tombstone is not about
        // it. The row goes and the file stays, to be matched to the row it
        // came from or to be uploaded as new. Kept, the row would call the
        // file in sync with something the server has deleted.
        if !row.is_dir
            && abs.is_file()
            && row.file_identity.as_deref().is_some_and(|own| {
                crate::identity::read(&abs).is_ok_and(|current| current != own)
            })
        {
            db.delete_file_record(root_id, &row.path)?;
            continue;
        }
        if !row.is_dir && abs.is_file() {
            match has_local_change(fs, Some(&row), &abs, reads.get(&abs)) {
                Ok(Some(false)) => {}
                Ok(Some(true)) => {
                    keep_as_new(db, fs, root_id, &row.path, &abs, reads.get(&abs))?;
                    continue;
                }
                // Written to right now: judged again by the next pull.
                Ok(None) => continue,
                Err(e) => {
                    warn!("incoming delete of '{}': cannot check the file: {e:#}", row.path);
                    continue;
                }
            }
        }
        if row.is_dir && abs.is_dir() {
            let rescued = changed_under(db, fs, &matcher, root_id, local_path, &abs, &reads)
                .and_then(|changed| match changed {
                    Some(changed) => {
                        rescue_descendants(db, fs, root_id, local_path, &row.path, &abs, changed).map(Some)
                    }
                    None => Ok(None),
                });
            let rescued = match rescued {
                Ok(Some(rescued)) => rescued,
                Ok(None) => continue,
                Err(e) => {
                    warn!("incoming delete of '{}': not removed: {e:#}", row.path);
                    continue;
                }
            };
            mark_server_initiated_remove(removes, root_id, &row.path);
            let saved: HashSet<&str> = rescued.iter().map(|(rel, _)| rel.as_str()).collect();
            let gone = remove_known(db, fs, removes, root_id, local_path, &abs, &saved)?;
            if !gone {
                // Without a row and not empty, the folder is not uploaded again.
                warn!(
                    "'{}' was deleted on the server; the folder stays for what is in it \
                     but not synced",
                    row.path,
                );
            }
            outcome.rescued.extend(rescued);
        } else {
            mark_server_initiated_remove(removes, root_id, &row.path);
            remove_local_entry(&abs)?;
        }
        db.delete_file_record(root_id, &row.path)?;
        outcome.applied_paths.push(row.path);
    }
    Ok(outcome)
}

/// Remove from the folder `dir_abs` what the server had (it has a row), what
/// has just been copied aside (`saved`), what holds no bytes here, system junk
/// and downloads of this client. What the user excluded from sync was never
/// there and stays, as do links, and with them the folders around them.
/// Returns whether the folder is gone.
fn remove_known(
    db: &LocalDb, fs: &dyn LocalFs, removes: &ServerRemoves, root_id: &str, local_path: &Path,
    dir_abs: &Path, saved: &HashSet<&str>,
) -> Result<bool> {
    let mut gone = false;
    for entry in walkdir::WalkDir::new(dir_abs).contents_first(true) {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type();
        if kind.is_dir() {
            match std::fs::remove_dir(path) {
                Ok(()) => gone = path == dir_abs,
                Err(e) if e.kind() == std::io::ErrorKind::DirectoryNotEmpty => {}
                Err(e) => return Err(e.into()),
            }
        } else if kind.is_file() {
            let rel = row_key(db, root_id, local_path, path)?;
            let known = db.get_file(root_id, &rel)?.is_some()
                || saved.contains(rel.as_str())
                || fs.is_dehydrated(path)
                || is_system_junk(&rel)
                || entry.file_name().to_str().is_some_and(is_staging_name);
            if !known {
                continue;
            }
            mark_server_initiated_remove(removes, root_id, &rel);
            std::fs::remove_file(path)?;
            // Gone from here: a row left would read as a local deletion.
            db.delete_file_record(root_id, &rel)?;
        }
    }
    Ok(gone)
}

/// Read, before the gate is taken, every file a staged delete would remove and
/// that only its content can clear: a large one takes long.
fn read_doubtful(
    db: &LocalDb, fs: &dyn LocalFs, root_id: &str, local_path: &Path,
) -> Result<HashMap<PathBuf, Read>> {
    let mut reads = HashMap::new();
    for row in db.list_pending_incoming_deletes(root_id)? {
        if canonicalize_server_path(&row.path).as_deref() != Some(row.path.as_str()) {
            continue;
        }
        let Ok(abs) = resolve_row_path(db, root_id, local_path, &row.path) else { continue };
        for file in walkdir::WalkDir::new(abs).into_iter().filter_map(|e| e.ok()) {
            if !file.file_type().is_file() {
                continue;
            }
            let Ok(rel) = row_key(db, root_id, local_path, file.path()) else { continue };
            let known = db.get_file(root_id, &rel)?;
            if matches!(has_local_change(fs, known.as_ref(), file.path(), None), Ok(None)) {
                // Unreadable: the delete waits.
                if let Ok(read) = read_unheld(fs, file.path()) {
                    reads.insert(file.path().to_path_buf(), read);
                }
            }
        }
    }
    Ok(reads)
}

/// The server has deleted the file, the user has written to it since: it stays,
/// as a new file.
fn keep_as_new(
    db: &LocalDb, fs: &dyn LocalFs, root_id: &str, rel: &str, abs: &Path, read: Option<&Read>,
) -> Result<()> {
    warn!("'{rel}' was deleted on the server but has local changes: kept, to be uploaded as new");
    let stamp = fs.stamp(abs)?;
    let mtime = abs.metadata()?.modified()?
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let hash = read.map_or(&[][..], |r| &r.hash);
    db.delete_file_record(root_id, rel)?;
    db.upsert_file(root_id, rel, stamp.size, mtime, hash, SyncStatus::Pending, None)?;
    db.set_file_identity(root_id, rel, &stamp.identity)?;
    Ok(())
}

/// The files under `dir_abs` with something the server never had. `None` while
/// one of them cannot be judged: written to right now, or brought here by a move
/// no row has followed yet.
fn changed_under(
    db: &LocalDb, fs: &dyn LocalFs, matcher: &IgnoreMatcher, root_id: &str, local_path: &Path,
    dir_abs: &Path, reads: &HashMap<PathBuf, Read>,
) -> Result<Option<Vec<(String, PathBuf)>>> {
    let mut changed = Vec::new();
    for entry in walkdir::WalkDir::new(dir_abs) {
        let entry = entry?;
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        let rel = row_key(db, root_id, local_path, path)?;
        let row = db.get_file(root_id, &rel)?;
        // Stays where it is, or is junk: nothing to rescue.
        if row.is_none()
            && (path.extension().is_some_and(|e| e == "tmp")
                || matcher.is_ignored_db_path(&rel, false)
                || is_system_junk(&rel))
        {
            continue;
        }
        // Not the file of the row at its path: it may be another row's, moved
        // here under a name the deleted folder had.
        let identity = match &row {
            Some(r) if r.file_identity.is_none() => None,
            _ => Some(fs.identity(path)?),
        };
        if let Some(identity) = identity.filter(|id| row.as_ref().and_then(|r| r.file_identity.as_ref()) != Some(id)) {
            for other in db.list_rows_by_identity(root_id, &identity)? {
                // A row left behind a link waits for its file as well.
                if other.path == rel
                    || skip_linked_rel(db, fs, root_id, local_path, &other.path)?
                        && db.get_file(root_id, &other.path)?.is_none()
                {
                    continue;
                }
                if !resolve_row_path(db, root_id, local_path, &other.path).is_ok_and(|p| p.exists()) {
                    return Ok(None);
                }
            }
        }
        match has_local_change(fs, row.as_ref(), path, reads.get(path))? {
            Some(true) => changed.push((rel, path.to_path_buf())),
            Some(false) => {}
            None => return Ok(None),
        }
    }
    Ok(Some(changed))
}

/// Copy the `changed` files and every not-yet-uploaded one under `dir_path` out
/// of the way before the directory is removed: a `.conflict.<ts>` sibling of
/// it, keeping the layout inside. A copy that fails keeps the directory.
fn rescue_descendants(
    db: &LocalDb, fs: &dyn LocalFs, root_id: &str, root_local_path: &Path, dir_path: &str, dir_abs: &Path,
    mut changed: Vec<(String, PathBuf)>,
) -> Result<Vec<(String, PathBuf)>> {
    let known: HashSet<PathBuf> = changed.iter().map(|(_, path)| path.clone()).collect();
    for rel in db.list_unsynced_under(root_id, dir_path)? {
        if skip_linked_rel(db, fs, root_id, root_local_path, &rel)? {
            continue;
        }
        // Propagated: the directory must not be removed around a file that
        // could not be looked at.
        let src = resolve_row_path(db, root_id, root_local_path, &rel)?;
        if src.is_file() && !known.contains(&src) {
            changed.push((rel, src));
        }
    }
    if changed.is_empty() {
        return Ok(Vec::new());
    }

    let rescue_root = make_conflict_path(dir_abs);
    let mut rescued = Vec::new();
    for (rel, src) in changed {
        // `rel` is rooted at the sync root; the part below `dir_path` is what
        // gets recreated inside the rescue directory.
        let Some(below) = rel.strip_prefix(dir_path).map(|s| s.trim_start_matches('/')) else {
            continue;
        };
        let dest = rescue_root.join(below);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(&src, &dest)?;
        rescued.push((rel, dest));
    }
    Ok(rescued)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::temp_dir;
    use crate::sync::is_server_initiated_remove;
    use crate::sync::local_fs::NoLocate;

    #[test]
    fn decide_incoming_bulk_delete_pauses_over_threshold_unconfirmed() {
        assert_eq!(
            decide_incoming_bulk_delete(6000, 10_000, false),
            IncomingBulkDeleteDecision::Pause,
        );
    }

    #[test]
    fn decide_incoming_bulk_delete_proceeds_under_threshold() {
        assert_eq!(
            decide_incoming_bulk_delete(3, 10_000, false),
            IncomingBulkDeleteDecision::Proceed,
        );
    }

    /// The AC's confirm path: once the user has signed off, the same wave
    /// that paused the root a moment ago must proceed.
    #[test]
    fn decide_incoming_bulk_delete_proceeds_over_threshold_once_confirmed() {
        assert_eq!(
            decide_incoming_bulk_delete(6000, 10_000, true),
            IncomingBulkDeleteDecision::Proceed,
        );
    }

    /// The flush step is what finally removes bytes + row, and — the bug the
    /// advisor caught — suppresses the watcher right here, not back when the
    /// row was staged (staging can be arbitrarily long before flush, e.g.
    /// waiting on user confirmation; the suppression TTL is only 30s).
    #[test]
    fn flush_incoming_deletes_removes_files_rows_and_suppresses_watcher() {
        let tmp = temp_dir();
        let db = LocalDb::open(tmp.path().join("db.sqlite")).unwrap();
        let file_abs = tmp.path().join("a.txt");
        std::fs::write(&file_abs, b"bytes").unwrap();
        // The bytes are the server's.
        let hash = blake3::hash(b"bytes");
        db.upsert_file("r1", "/a.txt", 5, 1, b"h", SyncStatus::PendingIncomingDelete, Some(hash.as_bytes())).unwrap();

        let removes: ServerRemoves = std::sync::Mutex::new(std::collections::HashMap::new());
        assert!(!is_server_initiated_remove(&removes, "r1", "/a.txt"), "nothing suppressed before flush");

        let outcome = flush_incoming_deletes(&db, &NoLocate, &removes, "r1", tmp.path()).unwrap();

        assert_eq!(outcome.applied_paths, vec!["/a.txt".to_string()]);
        assert!(!file_abs.exists(), "flush must remove the file from disk");
        assert!(db.get_file("r1", "/a.txt").unwrap().is_none(), "flush must remove the DB row");
        assert!(is_server_initiated_remove(&removes, "r1", "/a.txt"),
            "flush must suppress the watcher for the path it just removed");
    }

    /// Audit #2: even a staged row that names the root (legacy or hostile
    /// data) must never turn into a removal of the whole sync folder.
    #[test]
    fn flush_incoming_deletes_never_removes_the_sync_root() {
        let tmp = temp_dir();
        let db = LocalDb::open(tmp.path().join("db.sqlite")).unwrap();
        let root = tmp.path().join("root");
        std::fs::create_dir_all(root.join("docs")).unwrap();
        std::fs::write(root.join("docs/a.txt"), b"a").unwrap();
        db.upsert_dir("r1", "/", SyncStatus::PendingIncomingDelete).unwrap();
        db.upsert_dir("r1", "//docs/", SyncStatus::PendingIncomingDelete).unwrap();

        let removes: ServerRemoves = std::sync::Mutex::new(std::collections::HashMap::new());
        let outcome = flush_incoming_deletes(&db, &NoLocate, &removes, "r1", &root).unwrap();

        assert!(outcome.applied_paths.is_empty());
        assert!(root.join("docs/a.txt").exists(), "nothing on disk may be removed");
        assert!(db.get_file("r1", "/").unwrap().is_none(), "the bogus rows are dropped");
    }

    /// A staged directory takes local work inside its subtree with it
    /// (recursive removal) — a file queued for upload but never sent would
    /// otherwise lose its only copy. Same rescue `apply_server_change` always
    /// did for a live server-deleted directory, moved to flush time with the
    /// rest of the removal.
    #[test]
    fn flush_incoming_deletes_rescues_unsynced_descendants_of_a_staged_directory() {
        let tmp = temp_dir();
        let db = LocalDb::open(tmp.path().join("db.sqlite")).unwrap();
        let dir_abs = tmp.path().join("docs");
        std::fs::create_dir_all(&dir_abs).unwrap();
        std::fs::write(dir_abs.join("never-uploaded.txt"), b"local only").unwrap();

        db.upsert_dir("r1", "/docs", SyncStatus::PendingIncomingDelete).unwrap();
        db.upsert_file("r1", "/docs/never-uploaded.txt", 10, 1, b"h", SyncStatus::Pending, None).unwrap();

        let removes: ServerRemoves = std::sync::Mutex::new(std::collections::HashMap::new());
        let outcome = flush_incoming_deletes(&db, &NoLocate, &removes, "r1", tmp.path()).unwrap();

        assert!(!dir_abs.exists(), "the directory itself must still be removed");
        assert_eq!(outcome.rescued.len(), 1, "the never-uploaded descendant must be rescued, not lost");
        let (rel, conflict_copy) = &outcome.rescued[0];
        assert_eq!(rel, "/docs/never-uploaded.txt");
        assert!(conflict_copy.exists(), "rescued bytes must actually land on disk");
        assert_eq!(std::fs::read(conflict_copy).unwrap(), b"local only");
    }

    #[test]
    fn flush_incoming_deletes_removes_the_nfd_file_of_an_nfc_row() {
        let tmp = temp_dir();
        let db = LocalDb::open(tmp.path().join("db.sqlite")).unwrap();
        let dir = tmp.path().join("o\u{0308}");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("cafe\u{0301}.txt"), b"x").unwrap();
        let rel = "/\u{00F6}/caf\u{00E9}.txt";
        let hash = blake3::hash(b"x");
        db.upsert_file("r1", rel, 1, 1, b"h", SyncStatus::PendingIncomingDelete, Some(hash.as_bytes())).unwrap();

        let removes: ServerRemoves = std::sync::Mutex::new(std::collections::HashMap::new());
        flush_incoming_deletes(&db, &NoLocate, &removes, "r1", tmp.path()).unwrap();

        assert!(!dir.join("cafe\u{0301}.txt").exists());
        assert!(db.get_file("r1", rel).unwrap().is_none());
    }

    #[test]
    fn a_server_folder_delete_keeps_what_was_never_synced() {
        let tmp = temp_dir();
        let db = LocalDb::open(tmp.path().join("db.sqlite")).unwrap();
        let root = tmp.path().join("root");
        let docs = root.join("docs");
        std::fs::create_dir_all(docs.join("sub")).unwrap();
        std::fs::create_dir_all(docs.join("empty")).unwrap();
        let own_download = format!("x.bin.{}.tmp", uuid::Uuid::new_v4());
        for name in [".env", "sub/foreign.tmp", "a.txt", "sub/Thumbs.db", &own_download] {
            std::fs::write(docs.join(name), b"bytes").unwrap();
        }
        db.set_ignore_patterns(".env\nThumbs.db\n*.tmp").unwrap();
        let hash = blake3::hash(b"bytes");
        db.upsert_dir("r1", "/docs", SyncStatus::PendingIncomingDelete).unwrap();
        db.upsert_file("r1", "/docs/a.txt", 5, 1, b"h", SyncStatus::Synced, Some(hash.as_bytes())).unwrap();

        flush_incoming_deletes(&db, &NoLocate, &ServerRemoves::default(), "r1", &root).unwrap();

        assert!(docs.join(".env").exists());
        assert!(docs.join("sub/foreign.tmp").exists());
        for gone in ["a.txt", "sub/Thumbs.db", &own_download, "empty"] {
            assert!(!docs.join(gone).exists(), "{gone}");
        }
        assert!(db.list_rows_under("r1", "").unwrap().is_empty(), "no row is left to act on");

        crate::sync::walk::reconcile_local_inner(&db, &crate::test_support::sync_root("r1", &root)).unwrap();
        assert!(db.list_rows_under("r1", "").unwrap().is_empty(), "the folder is not uploaded again");
    }

    #[test]
    fn a_server_folder_delete_removes_a_folder_that_only_held_system_junk() {
        let tmp = temp_dir();
        let db = LocalDb::open(tmp.path().join("db.sqlite")).unwrap();
        std::fs::create_dir(tmp.path().join("docs")).unwrap();
        std::fs::write(tmp.path().join("docs/desktop.ini"), b"x").unwrap();
        db.upsert_dir("r1", "/docs", SyncStatus::PendingIncomingDelete).unwrap();

        flush_incoming_deletes(&db, &NoLocate, &ServerRemoves::default(), "r1", tmp.path()).unwrap();

        assert!(!tmp.path().join("docs").exists());
    }

    #[cfg(unix)]
    #[test]
    fn an_incoming_delete_does_not_reach_through_a_link() {
        let tmp = temp_dir();
        let db = LocalDb::open(tmp.path().join("db.sqlite")).unwrap();
        let root = tmp.path().join("root");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(tmp.path().join("outside")).unwrap();
        std::fs::write(tmp.path().join("outside/a.txt"), b"bytes").unwrap();
        std::os::unix::fs::symlink(tmp.path().join("outside"), root.join("link")).unwrap();
        let hash = blake3::hash(b"bytes");
        db.upsert_file("r1", "/link/a.txt", 5, 1, b"h", SyncStatus::PendingIncomingDelete, Some(hash.as_bytes())).unwrap();

        let outcome = flush_incoming_deletes(&db, &NoLocate, &ServerRemoves::default(), "r1", &root).unwrap();

        assert!(outcome.applied_paths.is_empty());
        assert!(tmp.path().join("outside/a.txt").exists());
        assert!(db.get_file("r1", "/link/a.txt").unwrap().is_none());
    }
}
