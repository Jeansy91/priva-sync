//! What a file on disk is and holds compared with its row, and the marks and
//! identities that record it.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::Result;
use tracing::{info, warn};

use crate::db::{LocalDb, LocalFile, SyncRootEntry, SyncStatus};

use super::{row_stands, server_known};
use super::journal::{held_paths, is_held};
use super::super::local_fs::{find, Held, LocalFs, Location, Stamp};
use super::super::paths::row_key;

/// What stands at a path, as far as a row is written from it.
#[derive(PartialEq)]
pub(in crate::sync) struct Look {
    identity: Option<Vec<u8>>,
    size:     u64,
    modified: Option<std::time::SystemTime>,
}

/// Taken before a file is judged or hashed, and again before the row is
/// written: the user may put another file there in between. What happens after
/// the second look is told by the watcher, or found by the next walk.
pub(in crate::sync) fn look(fs: &dyn LocalFs, path: &Path) -> Option<Look> {
    let meta = path.metadata().ok()?;
    Some(Look { identity: fs.identity(path).ok(), size: meta.len(), modified: meta.modified().ok() })
}

impl Look {
    /// The identity read then: what a row written from this look carries.
    pub(in crate::sync) fn identity(&self) -> Option<&[u8]> {
        self.identity.as_deref()
    }
}

/// Whether the file whose identity is `identity` still stands at `path`.
pub(in crate::sync) fn still_there(fs: &dyn LocalFs, path: &Path, identity: &[u8]) -> bool {
    fs.identity(path).is_ok_and(|now| now == identity)
}

/// Whether the file at `path` is certainly not the one `row` was made for.
pub(in crate::sync) fn is_other_file(fs: &dyn LocalFs, row: &LocalFile, path: &Path) -> bool {
    row.file_identity.as_deref().is_some_and(|own| fs.identity(path).is_ok_and(|current| current != own))
}

/// Whether a hydrated file still has the size and mtime of its row.
pub(super) fn untouched(row: &LocalFile, abs: &Path) -> bool {
    abs.metadata().map_or(true, |m| {
        let mtime = m.modified().ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs() as i64);
        m.len() as i64 == row.size && mtime == row.mtime
    })
}

/// Whether the placeholder of `row` may be shown as in sync: only when the
/// server has its content, or Windows may dehydrate an edit not yet uploaded.
pub(in crate::sync) fn may_mark_in_sync(fs: &dyn LocalFs, row: &LocalFile, abs: &Path) -> bool {
    row.sync_status == SyncStatus::Synced
        && (row.is_dir || fs.is_dehydrated(abs) || untouched(row, abs))
}

/// Mark the file at `path` in sync, when it is the file of the row at `rel` as
/// the server has it. Checked and marked on one exclusive handle: Windows may
/// drop the bytes of a marked file at any time, so a file the user puts there
/// meanwhile must never get the mark.
///
/// Without the mark, size and time do not tell that the content is the server's:
/// some programs keep both when they write. It is read then, and an edit found
/// that way is staged for upload.
pub(in crate::sync) fn mark_synced(db: &LocalDb, fs: &dyn LocalFs, root_id: &str, path: &Path, rel: &str) -> Result<()> {
    let in_sync_row = || -> Result<Option<LocalFile>> {
        Ok(db.get_file(root_id, rel)?.filter(|r| !r.is_dir && r.sync_status == SyncStatus::Synced))
    };
    // Marked already: nothing to do, and nothing to open.
    let Some(row) = in_sync_row()?.filter(|_| !fs.is_in_sync(path)) else { return Ok(()) };
    let read = read_to_compare(fs, &row, path)?;
    let mut held = fs.hold(path)?;
    let _gate = db.gate();
    let Some(row) = in_sync_row()? else { return Ok(()) };
    if row.file_identity.as_deref().is_some_and(|own| own != held.identity()) {
        return Ok(());
    }
    if fs.is_dehydrated(path) {
        return held.mark_in_sync(&row.path);
    }
    if row.size == held.size() && row.mtime == held.mtime() {
        match server_has_bytes(&row, &*held, read.as_ref())? {
            Some(true) => held.mark_in_sync(&row.path)?,
            Some(false) => stage_unnoticed_edit(db, root_id, &row.path, &*held)?,
            None => {}
        }
    }
    Ok(())
}

/// The hash of a file and what it looked like before it was read. Read with
/// nobody kept out; whoever acts on it checks the stamp again.
pub(in crate::sync) struct Read {
    pub stamp: Stamp,
    pub hash:  Vec<u8>,
}

pub(in crate::sync) fn read_unheld(fs: &dyn LocalFs, path: &Path) -> Result<Read> {
    let stamp = fs.stamp(path)?;
    Ok(Read { stamp, hash: fs.hash(path)? })
}

/// [`read_unheld`] where it is needed: the file has its bytes, no in-sync mark,
/// and its row would call it in sync by size and time.
pub(super) fn read_to_compare(fs: &dyn LocalFs, row: &LocalFile, path: &Path) -> Result<Option<Read>> {
    let meta = path.metadata()?;
    let mtime = meta.modified()?.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    let asked = !fs.is_dehydrated(path) && !fs.is_in_sync(path)
        && row.size == meta.len() as i64 && row.mtime == mtime;
    Ok(if asked { Some(read_unheld(fs, path)?) } else { None })
}

/// Whether the server has exactly the bytes of a held file whose size and time
/// are its row's; `None` when nothing tells, as after a write since `read`.
pub(super) fn server_has_bytes(row: &LocalFile, held: &dyn Held, read: Option<&Read>) -> Result<Option<bool>> {
    if held.in_sync() {
        return Ok(Some(true));
    }
    let Some(server) = row.server_hash.as_deref().filter(|h| !h.is_empty()) else { return Ok(None) };
    let Some(read) = read else { return Ok(None) };
    Ok((held.stamp()? == read.stamp).then(|| read.hash == server))
}

/// Whether dropping or replacing the bytes at `path`, where `row` stands, would
/// lose something the server never had. `None` when only reading the file tells,
/// and `read` is missing or older than the last write to it.
pub(in crate::sync) fn has_local_change(
    fs: &dyn LocalFs, row: Option<&LocalFile>, path: &Path, read: Option<&Read>,
) -> Result<Option<bool>> {
    if fs.is_dehydrated(path) {
        return Ok(Some(false));
    }
    let Some(row) = row else { return Ok(Some(true)) };
    // Marked in sync, nothing has been written: deleting many stays cheap.
    if fs.is_in_sync(path) && untouched(row, path) {
        return Ok(Some(false));
    }
    let Some(server) = row.server_hash.as_deref().filter(|h| !h.is_empty()) else { return Ok(Some(true)) };
    let Some(read) = read else { return Ok(None) };
    Ok((fs.stamp(path)? == read.stamp).then(|| read.hash != server))
}

pub(super) fn stage_unnoticed_edit(db: &LocalDb, root_id: &str, rel: &str, held: &dyn Held) -> Result<()> {
    info!("'{rel}' was written to with its size and time kept: to be uploaded");
    db.set_staged_metadata(root_id, rel, held.size(), held.mtime())?;
    db.set_status(root_id, rel, SyncStatus::Pending)
}

/// [`mark_synced`] for each, a failure noted and left to the next start.
pub(in crate::sync) fn mark_all(db: &LocalDb, fs: &dyn LocalFs, root_id: &str, marks: Vec<(PathBuf, String)>) {
    for (path, rel) in marks {
        if let Err(e) = mark_synced(db, fs, root_id, &path, &rel) {
            warn_once(&path, || warn!("cannot mark '{rel}' in sync: {e:#}"));
        }
    }
}

/// [`mark_synced`] for a row, or a folder, which has no bytes to lose.
pub(in crate::sync) fn mark_in_place(
    db: &LocalDb, fs: &dyn LocalFs, root_id: &str, path: &Path, row: &LocalFile,
) -> Result<()> {
    if row.is_dir {
        fs.retarget_placeholder(path, &row.path, true)
    } else {
        mark_synced(db, fs, root_id, path, &row.path)
    }
}

/// Placeholders nothing can be said about (left behind by older versions).
pub(super) fn warn_broken(path: &Path, blob: &str) {
    warn_once(path, || {
        warn!(
            "online-only file '{}' belongs to '{blob}', which this client no longer tracks; \
             it is left untouched and cannot be opened (check the server's trash)",
            path.display(),
        );
    });
}

/// Report something about `path` once per run, not on every cycle.
pub(super) fn warn_once(path: &Path, report: impl FnOnce()) {
    static REPORTED: Mutex<Option<HashSet<PathBuf>>> = Mutex::new(None);
    if REPORTED.lock().is_ok_and(|mut seen| seen.get_or_insert_default().insert(path.to_path_buf())) {
        report();
    }
}

/// Note `identity`, read from the entry at `path`, on the row `rel`. One file is
/// one row the server has: an online-only file another such row knows stays that
/// row's, as only its content can fill it. With local bytes a second row may
/// name it until the move in between is settled.
pub(in crate::sync) fn take_identity(
    db: &LocalDb, fs: &dyn LocalFs, root_id: &str, rel: &str, path: &Path, identity: &[u8],
) -> Result<bool> {
    let _gate = db.gate();
    if fs.is_dehydrated(path)
        && db.get_file(root_id, rel)?.as_ref().is_some_and(server_known)
        && db.list_rows_by_identity(root_id, identity)?.iter().any(|r| r.path != rel && server_known(r))
    {
        warn!("'{rel}' stands where another row's online-only file is: that file stays the other row's");
        return Ok(false);
    }
    // Read for an earlier look: not to be written for what is there by now.
    if !still_there(fs, path, identity) {
        return Ok(false);
    }
    db.set_file_identity(root_id, rel, identity)?;
    Ok(true)
}

/// Whether the row names a folder that no longer exists anywhere, while another
/// stands at its path.
pub(in crate::sync) fn has_stale_identity(fs: &dyn LocalFs, base: &Path, row: &LocalFile, path: &Path) -> bool {
    row.sync_status == SyncStatus::Synced
        && row.file_identity.as_deref().is_some_and(|own| {
            fs.identity(path).is_ok_and(|now| now != own) && find(fs, base, own) == Location::Gone
        })
}

/// Rows the server has that name the same file, as earlier versions left them:
/// the one whose path holds it is right. A row whose own path holds something
/// else gives the identity up for that of what stands there. One with nothing
/// at its path is left to the resolve step. Moves and deletes nothing.
pub(in crate::sync) fn settle_shared_identities(db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry) -> Result<()> {
    if !fs.can_locate() {
        return Ok(());
    }
    let _gate = db.gate();
    for identity in db.list_shared_identities(&root.id)? {
        let mut rows = db.list_rows_by_identity(&root.id, &identity)?;
        rows.retain(server_known);
        let mut holder = None;
        for row in &rows {
            let Some(abs) = row_stands(db, root, &row.path)? else { continue };
            if fs.identity(&abs).is_ok_and(|now| now == identity) {
                holder = Some((row.path.clone(), abs));
            }
        }
        let Some((holder, at)) = holder else { continue };
        // Online-only and made for another of these rows: not decidable here.
        if fs.is_dehydrated(&at)
            && fs.placeholder_path(&at).is_some_and(|blob| blob != holder && rows.iter().any(|r| r.path == blob))
        {
            continue;
        }
        let held = held_paths(db, &root.id)?;
        for row in rows.iter().filter(|r| r.path != holder) {
            if !matches!(row.sync_status, SyncStatus::Synced | SyncStatus::Pending) || is_held(&held, &row.path) {
                continue;
            }
            let Some(abs) = row_stands(db, root, &row.path)? else { continue };
            let Ok(current) = fs.identity(&abs) else { continue };
            if current == identity {
                continue;
            }
            info!("'{}' no longer names the file of '{holder}'", row.path);
            let free = db.list_rows_by_identity(&root.id, &current)?.iter().all(|r| r.path == row.path)
                && (!fs.is_dehydrated(&abs) || fs.placeholder_path(&abs).is_some_and(|b| b == row.path));
            if free {
                db.set_file_identity(&root.id, &row.path, &current)?;
            } else {
                db.clear_file_identity(&root.id, &row.path)?;
            }
            // What stands there need not be what the row was written for, and
            // size and mtime would not tell.
            if !row.is_dir && !fs.is_dehydrated(&abs)
                && row.server_hash.as_deref().is_some_and(|sent| super::hash_file(&abs).is_ok_and(|h| h != sent))
            {
                db.set_staged_metadata(&root.id, &row.path, row.size, row.mtime)?;
                db.set_status(&root.id, &row.path, SyncStatus::Pending)?;
            }
        }
    }
    Ok(())
}

/// Make the placeholder at `path` store `rel`, the path of the row the file
/// is. A file that replaced another still stores the path it came from, which
/// by the time it is made online-only may name nothing or another file. Left
/// alone while moves are journaled: the stored path is followed through them.
pub(in crate::sync) fn repoint(db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, path: &Path, rel: &str) {
    if fs.placeholder_path(path).is_none_or(|blob| blob == rel)
        || !db.list_moves(&root.id).is_ok_and(|ops| ops.is_empty())
    {
        return;
    }
    if let Err(e) = fs.retarget_placeholder(path, rel, false) {
        warn_once(path, || warn!("cannot update the placeholder identity of '{rel}': {e:#}"));
    }
}

/// Before "free up space": every file at `path` that is in sync stores its
/// row's path, also one an earlier version left with another. Windows gives no
/// notice when Explorer frees up by itself; there [`hydration_target`] has to
/// find the row by the file's identity.
#[cfg_attr(not(windows), allow(dead_code))]
pub(in crate::sync) fn repoint_synced(db: &LocalDb, fs: &dyn LocalFs, path: &Path) {
    let roots = db.list_sync_roots().unwrap_or_default();
    let Some(root) = roots.iter().find(|r| path.starts_with(&r.local_path)) else { return };
    let base = Path::new(&root.local_path);
    for entry in walkdir::WalkDir::new(path).into_iter().filter_map(|e| e.ok()) {
        if !entry.file_type().is_file() {
            continue;
        }
        let Ok(rel) = row_key(db, &root.id, base, entry.path()) else { continue };
        let Ok(Some(row)) = db.get_file(&root.id, &rel) else { continue };
        if row.sync_status == SyncStatus::Synced
            && server_known(&row)
            && row.file_identity.is_some()
            && row.file_identity == fs.identity(entry.path()).ok()
        {
            repoint(db, fs, root, entry.path(), &row.path);
        }
    }
}

/// Whether the file of `row` is known to be somewhere else than `path`.
pub(super) fn lives_elsewhere(fs: &dyn LocalFs, root: &SyncRootEntry, row: &LocalFile, path: &Path) -> bool {
    row.file_identity.as_deref().is_some_and(|own| {
        fs.identity(path).is_ok_and(|current| current != own)
            && matches!(find(fs, Path::new(&root.local_path), own), Location::At(found) if found != path)
    })
}
