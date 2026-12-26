//! Telling a move from a deletion, and carrying moves to the server (ADR-0101).
//!
//! One rule above all: the server never hears a delete for a row while its file
//! is still somewhere in the same sync folder under another name. A row follows
//! its file as soon as the move is known ([`LocalDb::record_move`]); what the
//! server still has to do is a journal entry, executed in order until through.
//!
//! Two sources of knowledge, neither of which depends on watcher events arriving
//! or arriving in order:
//!
//! - **From the vacated row** ([`verdict`]): ask the filesystem where the file
//!   with the row's identity is now.
//! - **From the new path** ([`adopt`]): a file without a row is matched to the
//!   row it came from, by identity or by the path its placeholder stores.
//!
//! Free functions over `&LocalDb` and [`LocalFs`], so all of it runs in tests.

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::Result;
use futures_util::future::try_join_all;
use futures_util::stream::{FuturesUnordered, StreamExt as _};
use tokio::sync::Semaphore;
use tracing::{info, warn};
use unicode_normalization::UnicodeNormalization as _;

use crate::api::{AuthedApi, DirEntry as ServerEntry, FileStatEntry, MoveOutcome};
use crate::db::{LocalDb, LocalFile, MoveOp, SyncRootEntry, SyncStatus};

use super::ignore::IgnoreMatcher;
use super::local_fs::{Held, find, LocalFs, Location, Stamp};
use super::paths::{relative_path, resolve_row_path, row_key};

/// What became of the file of a row that is missing from its path.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Verdict {
    /// The path holds the row's content (again); nothing was removed.
    Present,
    /// The file is now at this path of the same sync folder.
    Moved(String),
    /// Files of this folder moved elsewhere; they go first.
    ChildMoves(Vec<(String, String)>),
    /// Verifiably no longer in the sync folder: a deletion.
    Gone,
    /// Deleting would lose the only copy; say nothing to the server.
    Hold,
    /// Only a full walk can tell.
    NeedsWalk,
}

const PARKED: &str = ".privasync-swap-";

/// Whether `path` is, or is inside, a name a swap parks an entry under.
pub(super) fn is_parked(path: &str) -> bool {
    path.contains(PARKED)
}

fn under(path: &str, dir: &str) -> bool {
    path == dir || path.strip_prefix(dir).is_some_and(|rest| rest.starts_with('/'))
}

/// Whether the server has (or may have) something for this row. A directory row
/// cannot tell unless it is still waiting to be created, so it counts.
fn server_known(row: &LocalFile) -> bool {
    row.server_version >= 0
        || row.server_hash.is_some()
        || (row.is_dir && row.sync_status != SyncStatus::Pending)
}

fn server_has(db: &LocalDb, root_id: &str, path: &str) -> Result<bool> {
    Ok(db.get_file(root_id, path)?.as_ref().is_some_and(server_known)
        || db.list_rows_under(root_id, path)?.iter().any(server_known))
}

fn in_recycle_bin(path: &Path) -> bool {
    path.components().any(|c| c.as_os_str().eq_ignore_ascii_case("$recycle.bin"))
}

/// Whether nothing at `rel` is ever synced.
fn excluded(db: &LocalDb, rel: &str, is_dir: bool) -> bool {
    (!is_dir && (rel.ends_with(".tmp") || rel.contains(".conflict.")))
        || IgnoreMatcher::from_patterns(&db.get_ignore_patterns().unwrap_or_default())
            .is_ignored_db_path(rel, is_dir)
}

fn row_abs(db: &LocalDb, root: &SyncRootEntry, rel: &str) -> Result<PathBuf> {
    Ok(resolve_row_path(db, &root.id, Path::new(&root.local_path), rel)?)
}

fn in_other_root(db: &LocalDb, root: &SyncRootEntry, path: &Path) -> bool {
    db.list_sync_roots()
        .unwrap_or_default()
        .iter()
        .any(|r| r.id != root.id && path.starts_with(&r.local_path))
}

/// Whether the file at `path` is the content of `row`, by something stronger
/// than its identity: the path its placeholder stores, the size of a
/// dehydrated file (which cannot have been edited), or the content hash.
fn confirms(fs: &dyn LocalFs, row: &LocalFile, path: &Path) -> bool {
    if row.is_dir {
        return path.is_dir();
    }
    if fs.placeholder_path(path).is_some_and(|blob| blob == row.path) {
        return true;
    }
    let Ok(meta) = path.metadata() else { return false };
    if meta.is_dir() || meta.len() as i64 != row.size {
        return false;
    }
    fs.is_dehydrated(path)
        || super::hash_file(path).is_ok_and(|h| h == row.content_hash)
}

/// Whether the entry at `path` is the file of a row other than `own`.
fn is_other_rows_file(db: &LocalDb, fs: &dyn LocalFs, root_id: &str, path: &Path, own: &str) -> bool {
    fs.identity(path)
        .ok()
        .and_then(|id| db.list_rows_by_identity(root_id, &id).ok())
        .is_some_and(|rows| rows.iter().any(|r| r.path != own))
}

/// What stands at a path, as far as a row is written from it.
#[derive(PartialEq)]
pub(super) struct Look {
    identity: Option<Vec<u8>>,
    size:     u64,
    modified: Option<std::time::SystemTime>,
}

/// Taken before a file is judged or hashed, and again before the row is
/// written: the user may put another file there in between. What happens after
/// the second look is told by the watcher, or found by the next walk.
pub(super) fn look(fs: &dyn LocalFs, path: &Path) -> Option<Look> {
    let meta = path.metadata().ok()?;
    Some(Look { identity: fs.identity(path).ok(), size: meta.len(), modified: meta.modified().ok() })
}

impl Look {
    /// The identity read then: what a row written from this look carries.
    pub(super) fn identity(&self) -> Option<&[u8]> {
        self.identity.as_deref()
    }
}

/// Whether the file whose identity is `identity` still stands at `path`.
pub(super) fn still_there(fs: &dyn LocalFs, path: &Path, identity: &[u8]) -> bool {
    fs.identity(path).is_ok_and(|now| now == identity)
}

/// Whether the file at `path` is certainly not the one `row` was made for.
pub(super) fn is_other_file(fs: &dyn LocalFs, row: &LocalFile, path: &Path) -> bool {
    row.file_identity.as_deref().is_some_and(|own| fs.identity(path).is_ok_and(|current| current != own))
}

/// Where the file of `row` went. Reads only.
pub(super) fn verdict(db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, row: &LocalFile) -> Result<Verdict> {
    let base = Path::new(&root.local_path);
    let abs = row_abs(db, root, &row.path)?;
    let occupied = abs.try_exists()?;
    let location = match row.file_identity.as_deref() {
        Some(id) => find(fs, base, id),
        None => Location::Unverifiable,
    };
    let children = if row.is_dir { db.list_rows_under(&root.id, &row.path)? } else { Vec::new() };
    let any_dehydrated = |dir: &Path| {
        walkdir::WalkDir::new(dir)
            .into_iter()
            .filter_map(|e| e.ok())
            .any(|e| e.file_type().is_file() && fs.is_dehydrated(e.path()))
    };

    if let Location::At(found) = &location {
        match relative_path(base, found) {
            Ok(_) if in_recycle_bin(found) => {}
            Ok(_) => {
                let to = row_key(db, &root.id, base, found)?;
                if to == row.path {
                    return Ok(Verdict::Present);
                }
                let dehydrated = !row.is_dir && fs.is_dehydrated(found);
                if excluded(db, &to, row.is_dir) {
                    if dehydrated || (row.is_dir && any_dehydrated(found)) {
                        return Ok(Verdict::Hold);
                    }
                } else {
                    // A new file at the old path and the old one kept under
                    // another name is how editors save: an overwrite, unless
                    // the old content only exists on the server.
                    if !row.is_dir && occupied && !dehydrated && !moved_with_folder(db, fs, root, &row.path, &to)?
                        && !is_other_rows_file(db, fs, &root.id, &abs, &row.path)
                    {
                        return Ok(Verdict::Present);
                    }
                    return Ok(Verdict::Moved(to));
                }
            }
            // Outside the sync folder.
            Err(_) => {
                if !in_recycle_bin(found)
                    && in_other_root(db, root, found)
                    && (fs.is_dehydrated(found) || (row.is_dir && any_dehydrated(found)))
                {
                    return Ok(Verdict::Hold);
                }
            }
        }
    }

    if occupied && !row.is_dir {
        if location == Location::Unverifiable
            && row.file_identity.is_some()
            && fs.identity(&abs).ok() != row.file_identity
        {
            return Ok(Verdict::Hold);
        }
        // Another row's file now sits here; nothing to decide about this row
        // yet. The same test as before an upload, or the two would take turns.
        if location == Location::Unverifiable
            && row.file_identity.is_none()
            && server_known(row)
            && holds_another_rows_file(db, fs, root, &abs, &row.path)?
        {
            // A walk tells whether this row's file lives on under another name.
            if !db.walk_confirmed(&root.id, &row.path)? {
                return Ok(Verdict::NeedsWalk);
            }
            if fs.is_dehydrated(&abs) {
                return Ok(Verdict::Hold);
            }
        }
        return Ok(Verdict::Present);
    }

    let confirmed = db.walk_confirmed(&root.id, &row.path)?;
    if !row.is_dir {
        return Ok(match location {
            Location::Unverifiable if server_known(row) && !confirmed => Verdict::NeedsWalk,
            _ => Verdict::Gone,
        });
    }

    // A folder: nothing below it may still be around.
    if occupied && location == Location::Unverifiable {
        return Ok(Verdict::Present);
    }
    let mut moves = Vec::new();
    let mut unknown = location == Location::Unverifiable && children.is_empty();
    for child in &children {
        let Some(id) = child.file_identity.as_deref() else {
            unknown |= server_known(child);
            continue;
        };
        match find(fs, base, id) {
            Location::At(found) => match relative_path(base, &found) {
                Ok(_) if in_recycle_bin(&found) => {}
                Ok(_) => {
                    let to = row_key(db, &root.id, base, &found)?;
                    if to == child.path {
                        return Ok(Verdict::Present);
                    }
                    if excluded(db, &to, child.is_dir) {
                        if fs.is_dehydrated(&found) {
                            return Ok(Verdict::Hold);
                        }
                    } else if !row_abs(db, root, &child.path)?.try_exists()? || confirms(fs, child, &found) {
                        moves.push((child.path.clone(), to));
                    }
                }
                Err(_) => {
                    if in_other_root(db, root, &found) && fs.is_dehydrated(&found) {
                        return Ok(Verdict::Hold);
                    }
                }
            },
            Location::Gone => {}
            Location::Unverifiable => unknown = true,
        }
    }
    Ok(if !moves.is_empty() {
        Verdict::ChildMoves(moves)
    } else if abs.is_dir() {
        // Another folder stands at the name: the server keeps this one, and
        // what the old one held is deleted file by file.
        Verdict::Present
    } else if unknown && !confirmed {
        Verdict::NeedsWalk
    } else {
        Verdict::Gone
    })
}

fn parent_and_name(rel: &str) -> (&str, &str) {
    rel.rsplit_once('/').unwrap_or(("", rel))
}

/// Whether the file of the row at `from`, found at `to`, moved along with its
/// folder although something new stands at its old path: a folder renamed and
/// its old name taken again. An editor keeping a backup beside the file it
/// saves looks the same otherwise, so only on evidence: the same name in
/// another folder, which by its identity is the very folder of the old path, or
/// one the server has nothing in yet.
fn moved_with_folder(
    db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, from: &str, to: &str,
) -> Result<bool> {
    let ((from_dir, from_name), (to_dir, to_name)) = (parent_and_name(from), parent_and_name(to));
    if from_name != to_name || from_dir == to_dir || from_dir.is_empty() || to_dir.is_empty()
        || db.get_file(&root.id, to)?.as_ref().is_some_and(server_known)
    {
        return Ok(false);
    }
    let folder = db.get_file(&root.id, from_dir)?.and_then(|r| r.file_identity);
    let here = row_abs(db, root, to_dir)?;
    Ok(folder.is_some_and(|own| fs.identity(&here).is_ok_and(|now| now == own))
        || !server_has(db, &root.id, to_dir)?)
}

/// The folder move a file move is part of: while both paths end alike and the
/// old folder is gone while the new one is not on the server, the folder moved.
fn lift(db: &LocalDb, root: &SyncRootEntry, from: &str, to: &str) -> Result<(String, String)> {
    let (mut from, mut to) = (from.to_string(), to.to_string());
    loop {
        let ((from_dir, from_name), (to_dir, to_name)) = (parent_and_name(&from), parent_and_name(&to));
        if from_name != to_name
            || from_dir.is_empty()
            || to_dir.is_empty()
            || under(from_dir, to_dir)
            || under(to_dir, from_dir)
            || row_abs(db, root, from_dir)?.try_exists()?
            || server_has(db, &root.id, to_dir)?
        {
            return Ok((from, to));
        }
        (from, to) = (from_dir.to_string(), to_dir.to_string());
    }
}

/// Whether a move of the file row at `from` to `to` is still true of the disk:
/// what stands at `to` is that row's file, or its identity is found nowhere in
/// the folder any more. Never otherwise: whoever asks may have looked before
/// another thread moved the rows, or been told an old place.
///
/// Judged by the row as it is now, not as the caller read it. Not covered, as
/// there is nothing to compare: rows without identity, folders, and the
/// journal's own renames (parking during a swap, a free "(2)" name, a move
/// taken back).
fn stands_for(db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, from: &str, to: &str) -> Result<bool> {
    if !fs.can_locate() {
        return Ok(true);
    }
    let Some(own) = db.get_file(&root.id, from)?.filter(|r| !r.is_dir).and_then(|r| r.file_identity) else {
        return Ok(true);
    };
    if fs.identity(&row_abs(db, root, to)?).is_ok_and(|current| current == own) {
        return Ok(true);
    }
    let base = Path::new(&root.local_path);
    Ok(!matches!(find(fs, base, &own), Location::At(found)
        if relative_path(base, &found).is_ok() && !in_recycle_bin(&found)))
}

/// Let the rows follow a move from `from` to `to` and note what the server is
/// owed. The destination must not hold rows the server knows.
pub(super) fn apply_move(db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, from: &str, to: &str) -> Result<bool> {
    let _gate = db.gate();
    let row = db.get_file(&root.id, from)?;
    let is_dir = row.as_ref().is_none_or(|r| r.is_dir);
    let mut newcomers = Vec::new();
    if is_dir && fs.can_locate() {
        // Carried along as one, the rows would forget the files the server has
        // below the new name already, moved there since the folder was renamed,
        // and take what has meanwhile been uploaded to a new folder under the
        // old name. Entry by entry then.
        let mut staged = Vec::new();
        let mut sent = false;
        for row in db.list_rows_under(&root.id, from)? {
            if is_newcomer(db, fs, root, &row)? {
                sent |= server_known(&row);
                staged.push(row);
            }
        }
        if sent || server_has(db, &root.id, to)? {
            return merge_folder(db, fs, root, from, to);
        }
        // Only staged so far: set aside while the folder's rows move.
        for row in &staged {
            db.delete_file_record(&root.id, &row.path)?;
        }
        newcomers = staged;
    }
    let journal = server_has(db, &root.id, from)?;
    let moved = db.record_move_if(&root.id, from, to, is_dir, journal, || stands_for(db, fs, root, from, to))?;
    // Back where they are: no walk may come to stage them again.
    for row in newcomers {
        if row.is_dir {
            db.upsert_dir(&root.id, &row.path, SyncStatus::Pending)?;
        } else {
            db.upsert_file(&root.id, &row.path, row.size, row.mtime, &row.content_hash, SyncStatus::Pending, None)?;
        }
        if let Some(identity) = &row.file_identity {
            db.set_file_identity(&root.id, &row.path, identity)?;
        }
    }
    if !moved {
        return Ok(false);
    }
    info!("moved: {from} → {to}");
    let Some(row) = db.get_file(&root.id, to)? else { return Ok(true) };
    let abs = row_abs(db, root, to)?;
    // The event may be old news: something else can be at `to` by now. The row
    // keeps its own file then and is judged.
    // Without an identity the row cannot tell, but another row's online-only
    // file is certainly not its own.
    let anothers = row.file_identity.is_none()
        && fs.is_dehydrated(&abs)
        && is_other_rows_file(db, fs, &root.id, &abs, to);
    // A row with an identity never takes that of another file. Online-only,
    // that file holds other content than the row's: the one it stood for was
    // replaced, and is judged.
    // One look at which file is there, for what is judged and what is written:
    // the user may replace it in between.
    let there = fs.identity(&abs).ok();
    let foreign = !row.is_dir
        && row.file_identity.is_some()
        && there.is_some()
        && there != row.file_identity;
    if !row.is_dir && (anothers || (foreign && fs.is_dehydrated(&abs)) || lives_elsewhere(fs, root, &row, &abs)) {
        if row.sync_status != SyncStatus::Conflict {
            db.mark_disappeared(&root.id, to)?;
        }
        return Ok(true);
    }
    // With local bytes it was saved over: the upload pass settles that, and
    // only then is the file the row's.
    if foreign {
        if row.sync_status != SyncStatus::Conflict {
            db.set_status(&root.id, to, SyncStatus::Pending)?;
        }
        return Ok(true);
    }
    let mut another = false;
    if let Some(identity) = there {
        if !row.is_dir && row.file_identity.is_none() {
            another = check_content(db, fs, root, &row, &abs, to)?;
        }
        take_identity(db, fs, &root.id, to, &abs, &identity)?;
    }
    if row.sync_status == SyncStatus::Conflict {
        return Ok(true);
    }
    let status = if row.is_dir {
        if journal { SyncStatus::Synced } else { SyncStatus::Pending }
    } else if fs.is_dehydrated(&abs) {
        SyncStatus::Synced
    } else {
        // Anything the server does not have exactly is checked again by the
        // upload pass, which sends nothing when the hash already matches.
        if !another && untouched(&row, &abs) && row.server_hash.as_deref() == Some(row.content_hash.as_slice()) {
            SyncStatus::Synced
        } else {
            SyncStatus::Pending
        }
    };
    db.set_status(&root.id, to, status)?;
    Ok(true)
}

/// Whether a hydrated file still has the size and mtime of its row.
fn untouched(row: &LocalFile, abs: &Path) -> bool {
    abs.metadata().map_or(true, |m| {
        let mtime = m.modified().ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs() as i64);
        m.len() as i64 == row.size && mtime == row.mtime
    })
}

/// Whether the placeholder of `row` may be shown as in sync: only when the
/// server has its content, or Windows may dehydrate an edit not yet uploaded.
pub(super) fn may_mark_in_sync(fs: &dyn LocalFs, row: &LocalFile, abs: &Path) -> bool {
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
pub(super) fn mark_synced(db: &LocalDb, fs: &dyn LocalFs, root_id: &str, path: &Path, rel: &str) -> Result<()> {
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
pub(super) struct Read {
    pub stamp: Stamp,
    pub hash:  Vec<u8>,
}

pub(super) fn read_unheld(fs: &dyn LocalFs, path: &Path) -> Result<Read> {
    let stamp = fs.stamp(path)?;
    Ok(Read { stamp, hash: fs.hash(path)? })
}

/// [`read_unheld`] where it is needed: the file has its bytes, no in-sync mark,
/// and its row would call it in sync by size and time.
fn read_to_compare(fs: &dyn LocalFs, row: &LocalFile, path: &Path) -> Result<Option<Read>> {
    let meta = path.metadata()?;
    let mtime = meta.modified()?.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    let asked = !fs.is_dehydrated(path) && !fs.is_in_sync(path)
        && row.size == meta.len() as i64 && row.mtime == mtime;
    Ok(if asked { Some(read_unheld(fs, path)?) } else { None })
}

/// Whether the server has exactly the bytes of a held file whose size and time
/// are its row's; `None` when nothing tells, as after a write since `read`.
fn server_has_bytes(row: &LocalFile, held: &dyn Held, read: Option<&Read>) -> Result<Option<bool>> {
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
pub(super) fn has_local_change(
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

fn stage_unnoticed_edit(db: &LocalDb, root_id: &str, rel: &str, held: &dyn Held) -> Result<()> {
    info!("'{rel}' was written to with its size and time kept: to be uploaded");
    db.set_staged_metadata(root_id, rel, held.size(), held.mtime())?;
    db.set_status(root_id, rel, SyncStatus::Pending)
}

/// [`mark_synced`] for each, a failure noted and left to the next start.
pub(super) fn mark_all(db: &LocalDb, fs: &dyn LocalFs, root_id: &str, marks: Vec<(PathBuf, String)>) {
    for (path, rel) in marks {
        if let Err(e) = mark_synced(db, fs, root_id, &path, &rel) {
            warn_once(&path, || warn!("cannot mark '{rel}' in sync: {e:#}"));
        }
    }
}

/// [`mark_synced`] for a row, or a folder, which has no bytes to lose.
pub(super) fn mark_in_place(
    db: &LocalDb, fs: &dyn LocalFs, root_id: &str, path: &Path, row: &LocalFile,
) -> Result<()> {
    if row.is_dir {
        fs.retarget_placeholder(path, &row.path, true)
    } else {
        mark_synced(db, fs, root_id, path, &row.path)
    }
}

/// Placeholders nothing can be said about (left behind by older versions).
fn warn_broken(path: &Path, blob: &str) {
    warn_once(path, || {
        warn!(
            "online-only file '{}' belongs to '{blob}', which this client no longer tracks; \
             it is left untouched and cannot be opened (check the server's trash)",
            path.display(),
        );
    });
}

/// Report something about `path` once per run, not on every cycle.
fn warn_once(path: &Path, report: impl FnOnce()) {
    static REPORTED: Mutex<Option<HashSet<PathBuf>>> = Mutex::new(None);
    if REPORTED.lock().is_ok_and(|mut seen| seen.get_or_insert_default().insert(path.to_path_buf())) {
        report();
    }
}

/// Note `identity`, read from the entry at `path`, on the row `rel`. One file is
/// one row the server has: an online-only file another such row knows stays that
/// row's, as only its content can fill it. With local bytes a second row may
/// name it until the move in between is settled.
pub(super) fn take_identity(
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
pub(super) fn has_stale_identity(fs: &dyn LocalFs, base: &Path, row: &LocalFile, path: &Path) -> bool {
    row.sync_status == SyncStatus::Synced
        && row.file_identity.as_deref().is_some_and(|own| {
            fs.identity(path).is_ok_and(|now| now != own) && find(fs, base, own) == Location::Gone
        })
}

/// Rows the server has that name the same file, as earlier versions left them:
/// the one whose path holds it is right. A row whose own path holds something
/// else gives the identity up for that of what stands there. One with nothing
/// at its path is left to the resolve step. Moves and deletes nothing.
pub(super) fn settle_shared_identities(db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry) -> Result<()> {
    if !fs.can_locate() {
        return Ok(());
    }
    let _gate = db.gate();
    for identity in db.list_shared_identities(&root.id)? {
        let mut rows = db.list_rows_by_identity(&root.id, &identity)?;
        rows.retain(server_known);
        let mut holder = None;
        for row in &rows {
            let abs = row_abs(db, root, &row.path)?;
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
            let abs = row_abs(db, root, &row.path)?;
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

/// Look up where the entry at `path` (server path `rel`, no row of its own)
/// came from, and record the move. `true` when it was one.
pub(super) fn adopt(
    db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, path: &Path, rel: &str,
) -> Result<bool> {
    let _gate = db.gate();
    if db.get_file(&root.id, rel)?.is_some() {
        return Ok(false);
    }
    let Ok(meta) = path.metadata() else { return Ok(false) };
    let is_dir = meta.is_dir();
    let identity = fs.identity(path).ok();
    let dehydrated = !is_dir && fs.is_dehydrated(path);
    let blob = fs.placeholder_path(path).map(|b| {
        if db.get_file(&root.id, &b).ok().flatten().is_some() { b } else { b.nfc().collect() }
    });

    let mut candidates = match &identity {
        Some(id) => db.list_rows_by_identity(&root.id, id)?,
        None => Vec::new(),
    };
    if candidates.is_empty() {
        if let Some(blob) = blob.as_deref().filter(|b| *b != rel) {
            let known = db.get_file(&root.id, blob)?;
            candidates.extend(match known {
                Some(row) => Some(row),
                // Moved before, its placeholder not re-pointed yet.
                None => db.get_file(&root.id, &follow(&db.list_moves(&root.id)?, blob))?,
            });
        }
    }

    for row in candidates {
        if row.is_dir != is_dir || row.path == rel || under(rel, &row.path) {
            continue;
        }
        let old = row_abs(db, root, &row.path)?;
        if old.try_exists()? {
            let old_id = fs.identity(&old).ok();
            // The same entry under both names: on Windows a change of case.
            let renamed = old_id == identity
                && matches!(&identity, Some(id) if find(fs, Path::new(&root.local_path), id) == Location::At(path.to_path_buf()));
            // A different file there: only an online-only file is certainly
            // the original, anything else may be a copy or an editor's save.
            // Not so the row's own entry outside its old folder: a folder is
            // never copied with its identity, and a file that left its folder
            // was moved, not backed up.
            let own = identity.is_some() && row.file_identity == identity;
            let replaced = old_id != identity
                && (dehydrated
                    || (own && (is_dir || moved_with_folder(db, fs, root, &row.path, rel)?))
                    || is_other_rows_file(db, fs, &root.id, &old, &row.path));
            if !renamed && !replaced {
                continue;
            }
        }
        // Found by identity and gone from its old path: the same file, even
        // if edited since.
        let same_file = identity.is_some() && row.file_identity == identity && !old.try_exists()?;
        if !is_dir && !same_file && !confirms(fs, &row, path) {
            continue;
        }
        let (from, to) = lift(db, root, &row.path, rel)?;
        return apply_move(db, fs, root, &from, &to);
    }

    if dehydrated {
        if let Some(blob) = blob.filter(|b| b != rel) {
            warn_broken(path, &blob);
        }
    }
    Ok(false)
}

/// The entry at `rel` has a row, but its placeholder stores the path of another
/// one whose file is gone from there: an online-only file renamed onto this
/// path. Give that row the file's identity, so it is found here — a row written
/// by an older version has none of its own.
pub(super) fn claim(
    db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, path: &Path, rel: &str,
) -> Result<()> {
    let _gate = db.gate();
    let Some(blob) = fs.placeholder_path(path).filter(|b| b != rel) else { return Ok(()) };
    let Some(source) = db.get_file(&root.id, &blob)? else { return Ok(()) };
    let old = row_abs(db, root, &source.path)?;
    // Not one that only took over the name since, nor when the file is already
    // the file of the row it stands at.
    let accounted = db.get_file(&root.id, rel)?
        .is_some_and(|r| r.file_identity.is_some() && r.file_identity == fs.identity(path).ok());
    // The row may have taken the identity of a new, plain file put at its path
    // unheard, whose upload is still owed. The online file naming that path is
    // the row's own then, and the upload would go over its only content.
    let replaced = source.sync_status == SyncStatus::Pending
        && fs.is_dehydrated(path)
        && old.is_file()
        && fs.placeholder_path(&old).is_none();
    if source.is_dir
        || !server_known(&source)
        || accounted
        || (old.try_exists()? && fs.placeholder_path(&old).as_ref() == Some(&blob))
        || (!replaced && lives_elsewhere(fs, root, &source, path))
    {
        return Ok(());
    }
    if let Ok(identity) = fs.identity(path) {
        // A file another row already knows is that row's, whatever name it
        // still stores.
        if db.list_rows_by_identity(&root.id, &identity)?.iter().all(|r| r.path == source.path) {
            db.set_file_identity(&root.id, &source.path, &identity)?;
            if replaced {
                // It follows its file, and the new one is uploaded as new.
                db.mark_disappeared(&root.id, &source.path)?;
            }
        }
    }
    Ok(())
}

/// Whether `row` below a moved folder is no part of it: its file is at the
/// row's own path, in a new folder under the old name.
fn is_newcomer(db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, row: &LocalFile) -> Result<bool> {
    Ok(row.file_identity.is_some() && fs.identity(&row_abs(db, root, &row.path)?).ok() == row.file_identity)
}

/// A row without an identity is about to take one from the file at `path`,
/// which need not be the file it was written for. Size and mtime, all a walk
/// compares, can agree by chance, and the identity would vouch for the file
/// from then on: look at the content once.
fn check_content(
    db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, row: &LocalFile, path: &Path, rel: &str,
) -> Result<bool> {
    let differs = row.sync_status == SyncStatus::Synced
        && server_known(row)
        && !fs.is_dehydrated(path)
        // Only for a placeholder that says it was made for another path. A
        // plain file says nothing either way, and at the first start after an
        // update every one of them would be read in full.
        && fs.placeholder_path(path).is_some_and(|blob| blob != rel)
        && row.server_hash.as_deref()
            .is_some_and(|sent| super::hash_file(path).is_ok_and(|hash| hash != sent));
    if differs {
        // Also without the hash of the bytes that are not there: a later move
        // would take the row for untouched again.
        db.set_staged_metadata(&root.id, rel, row.size, row.mtime)?;
        db.set_status(&root.id, rel, SyncStatus::Pending)?;
    }
    Ok(differs)
}

/// Whether the file at `path` may be written over the row at `rel` — asked
/// before it is staged, and again before it is uploaded.
///
/// A row is one file. When another one is at its path while its own is still
/// elsewhere in the folder, the row follows its file first; `false` when that
/// cannot be done yet, and the row then waits to be judged. Writing over it is
/// right only when the old file is gone, or lives on under another name with
/// all its bytes local, as after an editor's backup save.
pub(super) fn settle_occupant(
    db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, path: &Path, rel: &str,
) -> Result<bool> {
    let _gate = db.gate();
    if !fs.can_locate() {
        return Ok(true);
    }
    let Some(row) = db.get_file(&root.id, rel)? else { return Ok(true) };
    if row.is_dir || !server_known(&row) || row.sync_status == SyncStatus::Conflict {
        return Ok(true);
    }
    let Ok(current) = fs.identity(path) else { return Ok(true) };
    let may = match row.file_identity.as_deref() {
        // Without an identity only the placeholder can tell it is another
        // file, and only by naming a row that has lost its own.
        None => {
            let other = holds_another_rows_file(db, fs, root, path, rel)?;
            if other {
                claim(db, fs, root, path, rel)?;
            }
            // Local bytes may go over the row once a walk has looked for its
            // old file and found it nowhere.
            let may = !other || (db.walk_confirmed(&root.id, rel)? && !fs.is_dehydrated(path));
            if !still_there(fs, path, &current) {
                return Ok(false);
            }
            if may {
                check_content(db, fs, root, &row, path, rel)?;
                take_identity(db, fs, &root.id, rel, path, &current)?;
            }
            may
        }
        Some(own) if own == current => true,
        Some(own) => {
            let base = Path::new(&root.local_path);
            match find(fs, base, own) {
                Location::Gone => true,
                Location::Unverifiable => false,
                Location::At(found) if relative_path(base, &found).is_err() || in_recycle_bin(&found) => {
                    !(fs.is_dehydrated(&found) && in_other_root(db, root, &found))
                }
                Location::At(found) => {
                    let to = row_key(db, &root.id, base, &found)?;
                    if to == rel {
                        true
                    } else if excluded(db, &to, false) {
                        !fs.is_dehydrated(&found)
                    } else if !fs.is_dehydrated(&found) && !moved_with_folder(db, fs, root, rel, &to)?
                        && !is_other_rows_file(db, fs, &root.id, path, rel)
                    {
                        true
                    } else {
                        move_row(db, fs, root, &row, &to)?
                    }
                }
            }
        }
    };
    // Another file by now: nothing decided here is about it. The next look.
    if !still_there(fs, path, &current) {
        return Ok(false);
    }
    // Held or not, the file here may name the row it came from. A walk must
    // not end without that, or it would confirm that row's file as gone.
    if !may && fs.is_dehydrated(path) {
        claim(db, fs, root, path, rel)?;
    }
    if !may
        && !matches!(row.sync_status, SyncStatus::Disappeared | SyncStatus::PendingDelete)
        && db.get_file(&root.id, rel)?.is_some()
    {
        db.mark_disappeared(&root.id, rel)?;
    }
    Ok(may)
}

/// Whether the entry at `path` is that of another row the server has, gone from
/// that row's own path: by identity, else by the path its placeholder stores.
/// A stored path without such a row says
/// nothing: programs save under a temporary name and rename, and the file is
/// the one of the row it stands at.
pub(super) fn holds_another_rows_file(
    db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, path: &Path, rel: &str,
) -> Result<bool> {
    let identity = fs.identity(path).ok();
    let is_dir = path.is_dir();
    if let Some(id) = &identity {
        for other in db.list_rows_by_identity(&root.id, id)? {
            if other.path != rel
                && other.is_dir == is_dir
                && server_known(&other)
                && fs.identity(&row_abs(db, root, &other.path)?).ok() != identity
            {
                return Ok(true);
            }
        }
    }
    let Some(blob) = fs.placeholder_path(path).filter(|b| b != rel) else { return Ok(false) };
    let now = follow(&db.list_moves(&root.id)?, &blob);
    // This row's own name from before a move.
    if now == rel {
        return Ok(false);
    }
    // The stored name itself, or where a journaled move has taken its row.
    for name in [blob.clone(), blob.nfc().collect(), now] {
        let other = db.get_file(&root.id, &name)?;
        let Some(other) = other.filter(|r| r.path != rel && r.is_dir == is_dir && server_known(r)) else {
            continue;
        };
        if other.file_identity.is_some() && other.file_identity != identity {
            continue;
        }
        let old = row_abs(db, root, &other.path)?;
        if !old.try_exists()? || fs.placeholder_path(&old).as_ref() != Some(&blob) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Make the placeholder at `path` store `rel`, the path of the row the file
/// is. A file that replaced another still stores the path it came from, which
/// by the time it is made online-only may name nothing or another file. Left
/// alone while moves are journaled: the stored path is followed through them.
pub(super) fn repoint(db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, path: &Path, rel: &str) {
    if fs.placeholder_path(path).is_none_or(|blob| blob == rel)
        || !db.list_moves(&root.id).is_ok_and(|ops| ops.is_empty())
    {
        return;
    }
    if let Err(e) = fs.retarget_placeholder(path, rel, false) {
        warn_once(path, || warn!("cannot update the placeholder identity of '{rel}': {e:#}"));
    }
}

/// Whether nothing is at `path` because the file of the row at `rel` has moved
/// on inside the folder, reported or not.
pub(super) fn moved_on(db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, path: &Path, rel: &str) -> Result<bool> {
    if !fs.can_locate() || path.try_exists()? {
        return Ok(false);
    }
    let base = Path::new(&root.local_path);
    Ok(db.get_file(&root.id, rel)?.and_then(|r| r.file_identity).is_some_and(|own| {
        matches!(find(fs, base, &own), Location::At(found)
            if relative_path(base, &found).is_ok() && !in_recycle_bin(&found))
    }))
}

/// Before anything is noticed, uploaded or fetched: rows of an older version
/// without an identity take it from their online-only file, wherever in the
/// folder that stands by now. Its placeholder cannot have been rewritten, so
/// the path it stores tells the row; once a later step has written another file
/// over that row, nothing tells the two apart any more (ADR-0101).
#[cfg(any(windows, test))]
pub(super) fn claim_online_only(db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry) -> Result<()> {
    if !fs.can_locate() {
        return Ok(());
    }
    let open: std::collections::HashSet<String> = db
        .list_rows_under(&root.id, "")?
        .into_iter()
        .filter(|r| !r.is_dir && server_known(r) && r.file_identity.is_none())
        .map(|r| r.path)
        .collect();
    if open.is_empty() {
        return Ok(());
    }
    let base = Path::new(&root.local_path);
    // The files by the row they name, and those naming none by where they are.
    let mut named: std::collections::HashMap<String, Vec<(String, Vec<u8>)>> = Default::default();
    let mut unnamed: Vec<(String, Vec<u8>)> = Vec::new();
    for entry in walkdir::WalkDir::new(base).into_iter().filter_map(|e| e.ok()) {
        if !entry.file_type().is_file() || in_recycle_bin(entry.path()) || !fs.is_dehydrated(entry.path()) {
            continue;
        }
        let Ok(rel) = row_key(db, &root.id, base, entry.path()) else { continue };
        let Ok(identity) = fs.identity(entry.path()) else { continue };
        let blob = fs.placeholder_path(entry.path()).unwrap_or_default();
        if db.get_file(&root.id, &blob)?.is_some() {
            named.entry(blob).or_default().push((rel, identity));
        } else {
            unnamed.push((rel, identity));
        }
    }
    for (path, files) in &named {
        if !open.contains(path) {
            continue;
        }
        let own = files.iter().find(|(rel, _)| rel == path);
        let found = match (own, files.as_slice()) {
            (Some(own), _) => Some(own),
            // Elsewhere. A file that replaced another before stores the path
            // it came from too, but it is what the row where it stands says.
            (None, [one]) => {
                let abs = row_abs(db, root, &one.0)?;
                let stands = db.get_file(&root.id, &one.0)?
                    .is_some_and(|r| untouched(&r, &abs) && !lives_elsewhere(fs, root, &r, &abs));
                (!stands).then_some(one)
            }
            _ => None,
        };
        if let Some((_, identity)) = own.or(found) {
            // Not one another row already knows as its file.
            if db.list_rows_by_identity(&root.id, identity)?.is_empty() {
                db.set_file_identity(&root.id, path, identity)?;
            }
        }
    }
    for (rel, identity) in unnamed {
        // A file another row knows, moved here under a temporary name it
        // still stores, is that row's.
        if open.contains(&rel)
            && !named.contains_key(&rel)
            && db.list_rows_by_identity(&root.id, &identity)?.is_empty()
        {
            db.set_file_identity(&root.id, &rel, &identity)?;
        }
    }
    Ok(())
}

#[cfg_attr(not(windows), allow(dead_code))]
/// Whether the local bytes of the file at `path` may be dropped: the server has
/// exactly them for the row of this very file. Freeing anything else leaves a
/// placeholder nothing can fill.
fn safe_to_free(
    db: &LocalDb, root: &SyncRootEntry, path: &Path, held: &dyn Held, read: Option<&Read>,
) -> Result<bool> {
    let _gate = db.gate();
    let rel = row_key(db, &root.id, Path::new(&root.local_path), path)?;
    // Nor while the server still has it elsewhere, or a second row means the
    // same file: which one is right has not been decided yet.
    let identity = held.identity();
    if is_held(&held_paths(db, &root.id)?, &rel)
        || db.list_rows_by_identity(&root.id, identity)?.len() > 1
    {
        return Ok(false);
    }
    let Some(row) = db.get_file(&root.id, &rel)? else { return Ok(false) };
    let its = !row.is_dir
        && row.sync_status == SyncStatus::Synced
        && row.server_hash.is_some()
        && row.file_identity.as_deref() == Some(identity)
        && row.size == held.size()
        && row.mtime == held.mtime();
    if !its {
        return Ok(false);
    }
    let server = server_has_bytes(&row, held, read)?;
    if server == Some(false) {
        stage_unnoticed_edit(db, &root.id, &rel, held)?;
    }
    Ok(server == Some(true))
}

#[cfg_attr(not(windows), allow(dead_code))]
/// What "free up space" left alone.
#[derive(Debug, Default)]
pub(crate) struct Kept {
    /// Files whose bytes are not safely on the server.
    pub unsynced: usize,
    /// Files the system refused to free.
    pub failed: usize,
}

#[cfg_attr(not(windows), allow(dead_code))]
/// "Free up space" at `path`, file by file, the bytes dropped through
/// [`LocalFs::hold`]. `free` unpins what has none to drop: an online-only file,
/// or a folder, which is asked for only when nothing in it had to stay.
pub(super) fn free_up_with(
    db: &LocalDb, fs: &dyn LocalFs, path: &Path, mut free: impl FnMut(&Path, bool) -> Result<()>,
) -> Kept {
    let mut kept = Kept::default();
    let roots = db.list_sync_roots().unwrap_or_default();
    let Some(root) = roots.iter().find(|r| path.starts_with(&r.local_path)) else { return kept };
    // While a row is looking for its file, what is made online-only changes how
    // the others are judged, up to a file opening as another one: nothing is
    // freed until the books are settled.
    let unsettled = db.list_vacated(&root.id).map_or(true, |rows| !rows.is_empty());
    let mut holding: HashSet<PathBuf> = HashSet::new();
    let mut said_unsettled = false;
    // Contents first, so that a folder knows whether anything stayed.
    for entry in walkdir::WalkDir::new(path).contents_first(true).into_iter().filter_map(|e| e.ok()) {
        let at = entry.path();
        let is_dir = entry.file_type().is_dir();
        if !is_dir && !entry.file_type().is_file() {
            continue;
        }
        let mut stays = holding.contains(at);
        if !is_dir && !fs.is_dehydrated(at) {
            let rel = row_key(db, &root.id, Path::new(&root.local_path), at);
            if !unsettled {
                let _gate = db.gate();
                repoint_synced(db, fs, at);
            }
            // Read before it is held: a large file takes long.
            let read = match rel.as_ref().ok().and_then(|rel| db.get_file(&root.id, rel).ok().flatten()) {
                Some(row) if !unsettled && row.sync_status == SyncStatus::Synced => {
                    read_to_compare(fs, &row, at).unwrap_or(None)
                }
                _ => None,
            };
            // Looked at and freed on one handle: the user may put another
            // file under this name at any moment.
            let held = fs.hold(at);
            match (held, rel) {
                (Ok(mut held), Ok(rel)) => {
                    // Nothing is recorded between the last look and the bytes going.
                    let _gate = db.gate();
                    let settled = !unsettled && db.list_vacated(&root.id).is_ok_and(|rows| rows.is_empty());
                    if settled && safe_to_free(db, root, at, &*held, read.as_ref()).unwrap_or(false) {
                        if let Err(e) = held.free(&rel) {
                            warn!("cannot free up '{}': {e:#}", at.display());
                            kept.failed += 1;
                            stays = true;
                        }
                    } else {
                        if settled {
                            warn!("not freeing up '{}': its content is not known to be on the server", at.display());
                        } else if !std::mem::replace(&mut said_unsettled, true) {
                            warn!("not freeing up anything in '{}' for now: changes on disk are still being settled", root.name);
                        }
                        kept.unsynced += 1;
                        stays = true;
                    }
                }
                (Ok(_), Err(e)) | (Err(e), _) => {
                    warn!("cannot free up '{}': {e:#}", at.display());
                    kept.failed += 1;
                    stays = true;
                }
            }
        } else if !stays && is_dir {
            // Unpinning a folder drops nothing by itself.
            let _ = free(at, true);
        } else if !stays {
            // Online-only already: unpinned, nothing is dropped.
            if let Err(e) = free(at, false) {
                warn!("cannot free up '{}': {e:#}", at.display());
                kept.failed += 1;
                stays = true;
            }
        }
        if stays {
            holding.extend(at.parent().map(Path::to_path_buf));
        }
    }
    kept
}

#[cfg_attr(not(windows), allow(dead_code))]
/// [`free_up_with`] on the real file system.
pub(crate) fn free_up(db: &LocalDb, path: &Path) -> Kept {
    free_up_with(db, &super::local_fs::SystemFs, path, |at, is_dir| {
        if is_dir {
            crate::cloud_files::set_unpinned(at)
        } else {
            crate::cloud_files::set_resident(at, false)
        }
    })
}

/// [`claim_online_only`] for every root, on the real file system.
#[cfg(windows)]
pub(crate) async fn claim_online_only_files(db: &Arc<LocalDb>, roots: &[SyncRootEntry]) {
    for root in roots {
        if !crate::cloud_files::placeholders_available_for(Path::new(&root.local_path)) {
            continue;
        }
        let (db, root) = (db.clone(), root.clone());
        let name = root.name.clone();
        let done = blocking(move || claim_online_only(&db, &super::local_fs::SystemFs, &root)).await;
        if let Err(e) = done {
            warn!("cannot record the file identities of '{name}' before connecting: {e:#}");
        }
    }
}

/// Before "free up space": every file at `path` that is in sync stores its
/// row's path, also one an earlier version left with another. Windows gives no
/// notice when Explorer frees up by itself; there [`hydration_target`] has to
/// find the row by the file's identity.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn repoint_synced(db: &LocalDb, fs: &dyn LocalFs, path: &Path) {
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
fn lives_elsewhere(fs: &dyn LocalFs, root: &SyncRootEntry, row: &LocalFile, path: &Path) -> bool {
    row.file_identity.as_deref().is_some_and(|own| {
        fs.identity(path).is_ok_and(|current| current != own)
            && matches!(find(fs, Path::new(&root.local_path), own), Location::At(found) if found != path)
    })
}

/// Whether applying a rename from the server, of the row at `old` (at `old_abs`)
/// to `new_abs`, would hand that row's identity to a file that is not its own:
/// one already standing at the target, or one that has taken the old path.
pub(super) fn takes_another_file(
    db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, old: &str, old_abs: &Path, new_abs: &Path,
) -> Result<bool> {
    let Some(row) = db.get_file(&root.id, old)?.filter(|r| !r.is_dir) else { return Ok(false) };
    let Some(own) = row.file_identity.as_deref() else { return Ok(false) };
    Ok(fs.identity(new_abs).is_ok_and(|current| current != own) || lives_elsewhere(fs, root, &row, old_abs))
}

/// Make room at `to` and move `from` there. `false` when that has to wait.
pub(super) fn move_row(db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, row: &LocalFile, to: &str) -> Result<bool> {
    let _gate = db.gate();
    let from = row.path.as_str();
    // The caller's copy may be from before another move: then there is nothing
    // left to do for it.
    let current = db.get_file(&root.id, from)?;
    if !current.is_some_and(|now| now.file_identity == row.file_identity && now.server_version == row.server_version) {
        return Ok(false);
    }
    if row.is_dir {
        if !server_has(db, &root.id, to)? {
            return apply_move(db, fs, root, from, to);
        }
        return merge_folder(db, fs, root, from, to);
    }

    // Before anything is parked or deleted for it.
    if !stands_for(db, fs, root, from, to)? {
        return Ok(false);
    }

    let Some(occupant) = db.get_file(&root.id, to)?.filter(server_known) else {
        let (from, to) = lift(db, root, from, to)?;
        return apply_move(db, fs, root, &from, &to);
    };
    let abs = row_abs(db, root, to)?;
    let base = Path::new(&root.local_path);
    let location = occupant.file_identity.as_deref().map_or(Location::Unverifiable, |id| find(fs, base, id));
    match location {
        // Two files swapped names: park the occupant, it moves on next.
        Location::At(found) if found != abs && relative_path(base, &found).is_ok() => {
            let parked = format!("{to}{PARKED}{}", uuid::Uuid::new_v4().simple());
            let still = || stands_for(db, fs, root, from, to);
            if !db.record_move_if(&root.id, to, &parked, occupant.is_dir, true, still)? {
                return Ok(false);
            }
            db.set_status(&root.id, &parked, SyncStatus::Disappeared)?;
            apply_move(db, fs, root, from, to)
        }
        Location::Unverifiable if !db.walk_confirmed(&root.id, to)? => {
            db.set_status(&root.id, to, SyncStatus::Disappeared)?;
            Ok(false)
        }
        // Replaced. An online-only file cannot be uploaded over the occupant,
        // so the occupant goes (to the server's trash) and the file moves.
        _ if fs.is_dehydrated(&abs) => {
            // Nothing replaced it if its own file stands there, or if both
            // rows mean the same one: deleting it would take the content.
            if occupant.file_identity.is_some()
                && (occupant.file_identity == row.file_identity || fs.identity(&abs).ok() == occupant.file_identity)
            {
                return Ok(false);
            }
            let still = || stands_for(db, fs, root, from, to);
            if !db.record_replaced(&root.id, to, occupant.server_version, true, still)? {
                return Ok(false);
            }
            apply_move(db, fs, root, from, to)
        }
        // With local bytes it is uploaded over the occupant instead.
        _ => {
            db.set_status(&root.id, to, SyncStatus::Pending)?;
            Ok(false)
        }
    }
}

/// A row the server has whose file should be at its path but is not judged yet.
fn judge_if_missing(db: &LocalDb, root: &SyncRootEntry, row: &LocalFile) -> Result<bool> {
    let open = matches!(row.sync_status, SyncStatus::Synced | SyncStatus::Pending)
        && server_known(row)
        && !row_abs(db, root, &row.path)?.try_exists()?;
    if open {
        db.mark_disappeared(&root.id, &row.path)?;
    }
    Ok(open)
}

/// The folder at `from` is now one with the folder at `to`, which the server
/// has too: move entry by entry, and remove the emptied one. `false` while
/// something is still to be decided.
fn merge_folder(db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, from: &str, to: &str) -> Result<bool> {
    // What the replaced folder had and the merged one has not.
    for row in db.list_rows_under(&root.id, to)? {
        judge_if_missing(db, root, &row)?;
    }
    let mut rows = db.list_rows_under(&root.id, from)?;
    // Files first, then the folders from the inside out.
    rows.sort_by_key(|r| (r.is_dir, std::cmp::Reverse(r.path.matches('/').count())));
    for listed in rows {
        let Some(row) = db.get_file(&root.id, &listed.path)? else { continue };
        if fs.can_locate() && is_newcomer(db, fs, root, &row)? {
            continue;
        }
        let target = format!("{to}{}", &row.path[from.len()..]);
        if row.is_dir && !db.list_rows_under(&root.id, &row.path)?.is_empty() {
            continue;
        }
        let target_abs = row_abs(db, root, &target)?;
        // The name alone says nothing: what stands there may be another file
        // while this one is somewhere else.
        if !target_abs.try_exists()? || (!row.is_dir && lives_elsewhere(fs, root, &row, &target_abs)) {
            // Moved elsewhere or deleted: judged like any other missing file.
            judge_if_missing(db, root, &row)?;
        } else if !row.is_dir {
            // One that has to wait, e.g. for the upload over the occupant,
            // is judged like a missing file meanwhile.
            if content_arrived(db, fs, root, &row, &target)? || !move_row(db, fs, root, &row, &target)? {
                judge_if_missing(db, root, &row)?;
            }
        } else if server_has(db, &root.id, &target)? {
            db.record_folder_removal(&root.id, &row.path)?;
        } else {
            apply_move(db, fs, root, &row.path, &target)?;
        }
    }
    let left = db.list_rows_under(&root.id, from)?;
    if !left.is_empty() {
        // Only newcomers: the old row stands for the new folder from now on.
        for row in &left {
            if !fs.can_locate() || !is_newcomer(db, fs, root, row)? {
                return Ok(false);
            }
        }
        let Ok(identity) = fs.identity(&row_abs(db, root, from)?) else { return Ok(false) };
        db.set_file_identity(&root.id, from, &identity)?;
        db.set_status(&root.id, from, SyncStatus::Synced)?;
        return Ok(true);
    }
    db.record_folder_removal(&root.id, from)?;
    Ok(true)
}

fn never_sent(row: &LocalFile) -> bool {
    !row.is_dir && row.server_version < 0 && row.server_hash.is_none()
}

/// A staged file the server never had which is, by identity, the file of a row
/// missing from its path, such as one parked during a swap: it was not created,
/// that row moved here. `true` when the row took over.
fn join_staged(db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, staged: &LocalFile) -> Result<bool> {
    if !never_sent(staged) || !db.get_file(&root.id, &staged.path)?.as_ref().is_some_and(never_sent) {
        return Ok(false);
    }
    let Ok(identity) = fs.identity(&row_abs(db, root, &staged.path)?) else { return Ok(false) };
    for old in db.list_rows_by_identity(&root.id, &identity)? {
        if old.path != staged.path
            && !old.is_dir
            && server_known(&old)
            && !row_abs(db, root, &old.path)?.try_exists()?
        {
            return apply_move(db, fs, root, &old.path, &staged.path);
        }
    }
    Ok(false)
}

/// Last look at an upload batch: drop what turns out to be a move, and every
/// upload that would go over a row whose file is elsewhere.
pub(super) fn prepare_upload_batch(db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, batch: &mut Vec<LocalFile>) {
    if !fs.can_locate() {
        return;
    }
    let check = |row: &LocalFile| -> Result<bool> {
        let _gate = db.gate();
        if row.is_dir || row.sync_status == SyncStatus::PendingDelete {
            return Ok(true);
        }
        if join_staged(db, fs, root, row)? {
            return Ok(false);
        }
        let abs = row_abs(db, root, &row.path)?;
        if !abs.is_file() {
            return Ok(true);
        }
        if !settle_occupant(db, fs, root, &abs, &row.path)? {
            return Ok(false);
        }
        // Moving rows around may have taken this one away.
        let kept = db.get_file(&root.id, &row.path)?.is_some_and(|now| now.server_version == row.server_version);
        // What is uploaded from here is this row's file from now on.
        if kept && !fs.is_dehydrated(&abs) {
            repoint(db, fs, root, &abs, &row.path);
        }
        Ok(kept)
    };
    batch.retain(|row| {
        check(row).unwrap_or_else(|e| {
            warn!("cannot check '{}' before its upload: {e:#}", row.path);
            false
        })
    });
}

/// Whether the server already holds `row`'s content at the path its file went
/// to, so that removing the old path removes nothing: the content the row last
/// had, or, edited before it replaced the file there, what is in that file now.
fn content_arrived(
    db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, row: &LocalFile, to: &str,
) -> Result<bool> {
    if row.is_dir {
        return Ok(false);
    }
    let Some(target) = db.get_file(&root.id, to)? else { return Ok(false) };
    if target.sync_status != SyncStatus::Synced || !server_known(&target) {
        return Ok(false);
    }
    let Some(sent) = target.server_hash.as_deref() else { return Ok(false) };
    if sent == row.content_hash.as_slice() {
        return Ok(true);
    }
    let abs = row_abs(db, root, to)?;
    // Its very file, online-only: what it holds is what the server has for the
    // row, and that is at `to` as well.
    if row.server_hash.as_deref() == Some(sent)
        && row.file_identity.is_some()
        && fs.identity(&abs).ok() == row.file_identity
        && fs.is_dehydrated(&abs)
    {
        return Ok(true);
    }
    // Only an edit: a file with the size and mtime a row in sync knows, but
    // other bytes, does not hold that row's content, however it came by them.
    let foreign = row.server_hash.as_deref() == Some(row.content_hash.as_slice()) && untouched(row, &abs);
    Ok(row.file_identity.is_some()
        && fs.identity(&abs).ok() == row.file_identity
        && !fs.is_dehydrated(&abs)
        && !foreign
        && super::hash_file(&abs).is_ok_and(|h| h == sent))
}

/// The server has `row`'s content at `to`: its old path goes. Where the file at
/// `to` is the row's own, it goes on as the file of the row there, or nothing
/// would follow it from then on.
fn retire_arrived(db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, row: &LocalFile, to: &str) -> Result<()> {
    db.set_status(&root.id, &row.path, SyncStatus::PendingDelete)?;
    if let Some(own) = row.file_identity.as_deref() {
        if still_there(fs, &row_abs(db, root, to)?, own) {
            db.set_file_identity(&root.id, to, own)?;
        }
    }
    Ok(())
}

/// Settle every row that is missing from its path. Returns whether a full walk
/// is needed to decide some of them.
pub(super) fn resolve_vacated(db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry) -> Result<bool> {
    let mut needs_walk = false;
    // A move can uncover the next one (swap, files leaving a deleted folder);
    // a second pass takes those up right away.
    for pass in 0..2 {
        let mut rows = db.list_vacated(&root.id)?;
        rows.sort_by_key(|r| (!r.is_dir, r.path.matches('/').count()));
        let mut moved = false;
        for listed in rows {
            // Read, judged and moved as one: other tasks move rows too.
            let _gate = db.gate();
            let Some(row) = db.get_file(&root.id, &listed.path)? else { continue };
            if !matches!(row.sync_status, SyncStatus::Disappeared | SyncStatus::PendingDelete) {
                continue;
            }
            let found = match verdict(db, fs, root, &row) {
                Ok(found) => found,
                Err(e) => {
                    warn!("cannot check '{}': {e:#}", row.path);
                    Verdict::Hold
                }
            };
            let wait = match found {
                // Another row's online-only file stands here: that one moves
                // onto this path, and until then this row is not in sync.
                Verdict::Present
                    if !row.is_dir && {
                        let abs = row_abs(db, root, &row.path)?;
                        fs.is_dehydrated(&abs)
                            && is_other_file(fs, &row, &abs)
                            && is_other_rows_file(db, fs, &root.id, &abs, &row.path)
                    } => true,
                Verdict::Present => {
                    let online = !row.is_dir && fs.is_dehydrated(&row_abs(db, root, &row.path)?);
                    if online && !server_known(&row) {
                        // Never sent, and an online-only file is there now: not
                        // this row's. Shown in sync, the next word from the
                        // server about the path would remove that file.
                        db.delete_file_record(&root.id, &row.path)?;
                    } else {
                        let status = if row.is_dir || online { SyncStatus::Synced } else { SyncStatus::Pending };
                        db.set_status(&root.id, &row.path, status)?;
                    }
                    false
                }
                Verdict::Moved(to) => {
                    if content_arrived(db, fs, root, &row, &to)? {
                        retire_arrived(db, fs, root, &row, &to)?;
                        false
                    } else if move_row(db, fs, root, &row, &to)? {
                        moved = true;
                        false
                    } else {
                        true
                    }
                }
                Verdict::ChildMoves(children) => {
                    for (from, to) in children {
                        let Some(child) = db.get_file(&root.id, &from)? else { continue };
                        // As for a single file: moving it again would only mark
                        // the target to be uploaded again, every time.
                        if content_arrived(db, fs, root, &child, &to)? {
                            retire_arrived(db, fs, root, &child, &to)?;
                        } else {
                            moved |= move_row(db, fs, root, &child, &to)?;
                        }
                    }
                    true
                }
                Verdict::Gone => {
                    // The second look (ADR-0063).
                    if row.sync_status == SyncStatus::Disappeared {
                        if row.disappeared_seen {
                            db.set_status(&root.id, &row.path, SyncStatus::PendingDelete)?;
                        } else if pass == 0 {
                            db.mark_disappeared_missed(&root.id, &row.path)?;
                            // Not twice within one call.
                            continue;
                        }
                    }
                    false
                }
                Verdict::Hold => true,
                Verdict::NeedsWalk => {
                    needs_walk = true;
                    true
                }
            };
            // A delete that is not certain must not be queued or counted by
            // the bulk-delete guard.
            if wait && db.get_file(&root.id, &row.path)?.is_some_and(|r| r.sync_status == SyncStatus::PendingDelete) {
                db.set_status(&root.id, &row.path, SyncStatus::Disappeared)?;
            }
        }
        if !moved {
            break;
        }
    }
    Ok(needs_walk)
}

/// The last check before a DELETE leaves the client.
pub(super) fn may_delete(db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, row: &LocalFile) -> bool {
    if !fs.can_locate() {
        return true;
    }
    let _gate = db.gate();
    // Moved away in the meantime: there is nothing at this path to delete.
    let Ok(Some(current)) = db.get_file(&root.id, &row.path) else { return false };
    let judged = match verdict(db, fs, root, &current) {
        Ok(Verdict::Gone) => true,
        Ok(Verdict::Moved(to)) => content_arrived(db, fs, root, &current, &to).unwrap_or(false),
        _ => false,
    };
    judged && !holds_online_file(db, fs, root, &current).unwrap_or_else(|e| {
        warn!("cannot check '{}' before its deletion: {e:#}", current.path);
        true
    })
}

/// Everything the server lists directly in `folder`.
async fn list_folder(
    api: &AuthedApi, root: &SyncRootEntry, folder: &str, slots: &Semaphore,
) -> Result<Vec<ServerEntry>> {
    let (mut entries, mut cursor) = (Vec::new(), String::new());
    loop {
        let _slot = slots.acquire().await?;
        let page = api
            .call(|snap| {
                let cursor = &cursor;
                async move { snap.list_dir(&root.server_root_id, folder, cursor, root.is_mount()).await }
            })
            .await?;
        entries.extend(page.entries);
        if page.next_cursor.is_empty() {
            return Ok(entries);
        }
        cursor = page.next_cursor;
    }
}

/// How many folder deletes, and requests of theirs, are on the way at once. Few:
/// the server takes the deletes of one sync folder one after the other.
pub(super) const FOLDER_DELETES: usize = 3;

/// Run `delete` for each of `folders`, those outside of each other side by
/// side. A folder waits for the one it is in, whose delete answers it.
pub(super) async fn delete_outermost_first<F, Fut>(
    mut folders: Vec<LocalFile>, stop: impl Fn() -> bool, delete: F,
) where
    F: Fn(LocalFile) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    while !folders.is_empty() && !stop() {
        let queued: HashSet<String> = folders.iter().map(|f| f.path.clone()).collect();
        let (now, inside): (Vec<_>, Vec<_>) = folders.into_iter().partition(|f| {
            !std::iter::successors(Some(parent_and_name(&f.path).0), |d| Some(parent_and_name(d).0))
                .take_while(|d| !d.is_empty())
                .any(|d| queued.contains(d))
        });
        folders = inside;
        let (mut next, mut running) = (now.into_iter(), FuturesUnordered::new());
        loop {
            while running.len() < FOLDER_DELETES && !stop() {
                let Some(folder) = next.next() else { break };
                running.push(delete(folder));
            }
            if running.next().await.is_none() {
                break;
            }
        }
    }
}

/// What became of the delete of a folder.
#[derive(Debug, PartialEq)]
pub(super) enum FolderDelete {
    Deleted,
    /// Something below it is not settled yet, or it stands again: not now.
    Waits,
    /// The server has files in it that nothing here deletes: it stays there.
    Kept,
}

/// Delete a folder on the server. The server takes along everything below it,
/// whatever its version, so only when each file it has there is one deleted
/// here (a row below the folder with that content and no file) or an excluded
/// one without a row. Otherwise the former are deleted one by one and the
/// folder stays with the rest. The caller sends nothing else meanwhile: an
/// upload into the folder would go with it.
pub(super) async fn delete_folder(
    db: &LocalDb, api: &AuthedApi, root: &SyncRootEntry, row: &LocalFile, slots: &Semaphore,
) -> Result<FolderDelete> {
    let dir = row.path.as_str();
    let sent = {
        let _gate = db.gate();
        if row_abs(db, root, dir)?.is_dir() {
            db.set_status(&root.id, dir, SyncStatus::Synced)?;
            return Ok(FolderDelete::Waits);
        }
        let moving = db.list_moves(&root.id)?.iter().any(|o| {
            !o.remote_done && [&o.from_path, &o.to_path].into_iter().any(|p| under(p, dir) || under(dir, p))
        });
        if moving {
            return Ok(FolderDelete::Waits);
        }
        // What is queued or undecided below it is settled first. Folders
        // queued for deletion go with this one.
        for below in db.list_rows_under(&root.id, dir)? {
            let open = match below.sync_status {
                SyncStatus::Disappeared => true,
                _ if below.is_dir => row_abs(db, root, &below.path)?.is_dir(),
                SyncStatus::Synced | SyncStatus::Conflict => false,
                _ => true,
            };
            if open {
                return Ok(FolderDelete::Waits);
            }
        }
        in_flight(db, &root.id, dir, row.file_identity.clone())
    };
    let paths = vec![dir.to_string()];
    let stat = async {
        let _slot = slots.acquire().await?;
        api.call_client(|c| {
            let paths = &paths;
            async move { c.read().await.stat_files(&root.server_root_id, root.is_mount(), paths).await }
        })
        .await
    };
    let (stats, mut listed) = tokio::try_join!(stat, list_folder(api, root, dir, slots))?;
    let a_file = live(&stats, dir).is_some_and(|s| !s.is_dir);

    // Level by level, the folders of one level side by side.
    let (mut folders, mut files) = (vec![dir.to_string()], Vec::new());
    loop {
        let mut below = Vec::new();
        for entry in listed {
            if entry.is_dir {
                below.push(entry.path);
            } else {
                files.push((entry.path, entry.content_hash));
            }
        }
        if below.is_empty() {
            break;
        }
        folders.extend(below.iter().cloned());
        listed = try_join_all(below.iter().map(|folder| list_folder(api, root, folder, slots)))
            .await?
            .into_iter()
            .flatten()
            .collect();
    }
    let (mut deleted_here, mut others) = (Vec::new(), Vec::new());
    for (path, hash) in files {
        // An excluded file may have no row, ever: it goes with the folder.
        if excluded(db, &path, false) && db.get_file(&root.id, &path)?.is_none() {
            continue;
        }
        let known = db.get_file(&root.id, &path)?.filter(|r| {
            let had = r.server_hash.as_deref().unwrap_or(&r.content_hash);
            !r.is_dir && hex::encode(had) == hash
        });
        match known {
            Some(r) if !row_abs(db, root, &path)?.try_exists()? => deleted_here.push(r),
            _ => others.push(path),
        }
    }

    if !a_file && others.is_empty() {
        let version = row.server_version;
        let _slot = slots.acquire().await?;
        let answer = api
            .call(|snap| async move { snap.delete_file(&root.server_root_id, dir, version, root.is_mount()).await })
            .await?;
        if matches!(answer, crate::api::DeleteOutcome::Deleted) {
            let _gate = db.gate();
            // The rows of the folders below are answered with it.
            for below in db.list_rows_under(&root.id, dir)? {
                if below.is_dir && !row_abs(db, root, &below.path)?.try_exists()? {
                    db.delete_file_record(&root.id, &below.path)?;
                }
            }
            forget_deleted(db, root, dir, &sent)?;
            return Ok(FolderDelete::Deleted);
        }
    }
    info!("'{dir}' still holds other files on the server, only what was deleted here goes");
    for file in deleted_here {
        let sent = in_flight(db, &root.id, &file.path, file.file_identity.clone());
        let (path, version) = (file.path.as_str(), file.server_version);
        let answer = api
            .call(|snap| async move { snap.delete_file(&root.server_root_id, path, version, root.is_mount()).await })
            .await?;
        forget_deleted(db, root, path, &sent)?;
        if !matches!(answer, crate::api::DeleteOutcome::Deleted) {
            others.push(file.path);
        }
    }
    // The pull may be past what stays: fetch it again. Noted before the row
    // goes, so an abort in between loses neither.
    for path in others.into_iter().chain(folders) {
        db.record_failed_server_change(&root.id, &path, "kept when its folder was deleted here", 0)?;
    }
    forget_deleted(db, root, dir, &sent)?;
    Ok(FolderDelete::Kept)
}

// ─── The safety net before a DELETE ──────────────────────────────────────────
//
// Whatever the rows say: a file that exists on the server only and is still in
// the sync folder is not deleted there. It is looked for by the identity of the
// row that is to go, so no wrong bookkeeping can talk the client into it.

enum Online {
    /// Online-only, in the sync folder, under this server path.
    At(String),
    /// Deleted, outside, in the recycle bin, or with its content on disk.
    No,
    Unknown,
}

fn online_file(db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, identity: &[u8]) -> Result<Online> {
    let base = Path::new(&root.local_path);
    let found = match find(fs, base, identity) {
        Location::At(found) => found,
        Location::Gone => return Ok(Online::No),
        Location::Unverifiable => return Ok(Online::Unknown),
    };
    if relative_path(base, &found).is_err() || in_recycle_bin(&found) || !fs.is_dehydrated(&found) {
        return Ok(Online::No);
    }
    Ok(Online::At(row_key(db, &root.id, base, &found)?))
}

/// Whether the server has the content `sent` for the row at `at` as well, so
/// that removing it from `path` removes nothing.
fn held_elsewhere(db: &LocalDb, root_id: &str, path: &str, at: &str, sent: Option<&[u8]>) -> Result<bool> {
    Ok(at != path
        && sent.is_some()
        && db.get_file(root_id, at)?
            .is_some_and(|r| r.sync_status == SyncStatus::Synced && r.server_hash.as_deref() == sent))
}

/// The row at `at` claims the very file that belongs to another one, which is
/// to get it back: it lets go. The server keeps what it has for it, and the
/// pull brings that back.
fn release_claim(db: &LocalDb, root_id: &str, at: &str, identity: &[u8]) -> Result<()> {
    if db.get_file(root_id, at)?.is_some_and(|r| r.file_identity.as_deref() == Some(identity)) {
        let owed: Vec<MoveOp> = db.list_moves(root_id)?.into_iter().filter(|o| !o.remote_done).collect();
        db.record_failed_server_change(root_id, &unfollow(&owed, at), "two local rows meant one file", 0)?;
        db.delete_file_record(root_id, at)?;
    }
    Ok(())
}

fn warn_spared(path: &str, at: &str) {
    warn!("not deleting '{path}' on the server: its online-only file is still here, as '{at}'");
}

/// Whether deleting `row` (a folder: anything in it) would take the content of
/// an online-only file that is still in the sync folder.
fn holds_online_file(db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, row: &LocalFile) -> Result<bool> {
    let mut rows = if row.is_dir { db.list_rows_under(&root.id, &row.path)? } else { Vec::new() };
    rows.push(row.clone());
    let mut held = false;
    for row in rows.iter().filter(|r| !r.is_dir && server_known(r)) {
        let Some(identity) = row.file_identity.as_deref() else { continue };
        let Online::At(at) = online_file(db, fs, root, identity)? else { continue };
        if held_elsewhere(db, &root.id, &row.path, &at, row.server_hash.as_deref())? {
            continue;
        }
        warn_spared(&row.path, &at);
        if at != row.path {
            release_claim(db, &root.id, &at, identity)?;
        }
        held = true;
    }
    Ok(held)
}

/// A name beside `path` that nothing here uses.
fn unused_name(db: &LocalDb, root: &SyncRootEntry, path: &str) -> Result<String> {
    let (dir, name) = parent_and_name(path);
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, format!(".{ext}")),
        _ => (name, String::new()),
    };
    let ops = db.list_moves(&root.id)?;
    for n in 2..1000 {
        let free = format!("{dir}/{stem} ({n}){ext}");
        if db.get_file(&root.id, &free)?.is_none()
            && !row_abs(db, root, &free)?.try_exists()?
            && !ops.iter().any(|o| under(&o.from_path, &free) || under(&o.to_path, &free))
        {
            return Ok(free);
        }
    }
    anyhow::bail!("no free name beside '{path}'")
}

/// What to do with the journaled delete `op` of a file.
#[derive(PartialEq, Eq)]
enum Delete {
    Send,
    /// Not sent; its file has a row again.
    Spared,
    Unknown,
}

/// The last check before a journaled DELETE. Its file, found again online-only,
/// gets its row back with what the server has for it: at the path the server
/// has it, or, when that row is another file's by now, under a free name the
/// server moves it to first. From there it follows its file like any other.
fn spare_replaced(db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, op: &MoveOp) -> Result<Delete> {
    let _gate = db.gate();
    // Entries from before the identity was journaled are sent as they were.
    let Some(file) = db.replaced_file(op.id)? else { return Ok(Delete::Send) };
    if !fs.can_locate() {
        return Ok(Delete::Send);
    }
    let at = match online_file(db, fs, root, &file.identity)? {
        Online::At(at) => at,
        Online::No => return Ok(Delete::Send),
        Online::Unknown => return Ok(Delete::Unknown),
    };
    let path = op.from_path.as_str();
    if held_elsewhere(db, &root.id, path, &at, file.server_hash.as_deref())? {
        return Ok(Delete::Send);
    }
    warn_spared(path, &at);
    release_claim(db, &root.id, &at, &file.identity)?;
    let later = db.list_moves(&root.id)?.into_iter()
        .any(|o| o.id > op.id && (under(&o.from_path, path) || under(&o.to_path, path)));
    if !later && db.get_file(&root.id, path)?.is_none() {
        let status = if at == path { SyncStatus::Synced } else { SyncStatus::Disappeared };
        db.restore_replaced(&root.id, op, &file, path, status, false)?;
    } else {
        let free = unused_name(db, root, path)?;
        db.restore_replaced(&root.id, op, &file, &free, SyncStatus::Disappeared, true)?;
    }
    Ok(Delete::Spared)
}

// ─── Requests in flight ───────────────────────────────────────────────────────
//
// The watcher goes on recording while the server is asked: what was read before
// a request says nothing about where things stand when its answer comes. Every
// answer is applied under the gate, to the journal and rows as they are then.

/// What a request about a path started from.
pub(super) struct InFlight {
    ops:      HashSet<i64>,
    identity: Option<Vec<u8>>,
    /// Where rows carried the identity already.
    rows:     Vec<String>,
    /// Size and mtime the row had staged.
    staged:   Option<(i64, i64)>,
    /// The server had nothing at the path, as far as this client knows.
    unknown:  bool,
}

pub(super) fn in_flight(db: &LocalDb, root_id: &str, path: &str, identity: Option<Vec<u8>>) -> InFlight {
    let _gate = db.gate();
    let ops = db.list_moves(root_id).unwrap_or_default().iter().map(|o| o.id).collect();
    let rows = identity.as_deref()
        .and_then(|id| db.list_rows_by_identity(root_id, id).ok())
        .unwrap_or_default()
        .into_iter().map(|r| r.path).collect();
    let row = db.get_file(root_id, path).ok().flatten();
    let unknown = row.as_ref().is_none_or(never_sent);
    let staged = row.map(|r| (r.size, r.mtime));
    InFlight { ops, identity, rows, staged, unknown }
}

impl InFlight {
    fn newer(&self, db: &LocalDb, root_id: &str) -> Result<Vec<MoveOp>> {
        Ok(db.list_moves(root_id)?.into_iter().filter(|o| !self.ops.contains(&o.id)).collect())
    }
}

/// The path of the row that the answer to a request about the file at `path`
/// belongs to by now; `None` when there is none to be sure of. The caller holds
/// the gate.
pub(super) fn arrived_at(db: &LocalDb, root_id: &str, path: &str, sent: &InFlight) -> Result<Option<String>> {
    let Some(now) = stands_at(&sent.newer(db, root_id)?, path) else { return Ok(None) };
    if now == path {
        // Gone to a row of its own without the journal: the server has never
        // heard of this file, and another one may have the path.
        if let Some(identity) = sent.identity.as_deref() {
            let rows = db.list_rows_by_identity(root_id, identity)?;
            if rows.iter().all(|r| r.path != path) && rows.iter().any(|r| !sent.rows.contains(&r.path)) {
                return Ok(None);
            }
        }
    }
    Ok(Some(now))
}

/// Where the row for what the server has at `path` is after `newer`. `None`
/// when it was deleted, or another file has been moved onto the path: the row
/// there then stands for that one's server path.
fn stands_at(newer: &[MoveOp], path: &str) -> Option<String> {
    fate(newer, path).ok().filter(|now| unfollow(newer, now) == path)
}

/// Where an upload's answer went.
pub(super) struct Recorded {
    pub path:  String,
    /// Nothing happened to it meanwhile: the row is in sync.
    pub clean: bool,
}

/// Enter what the server answered to the upload of `path`. The server has the
/// bytes there from now on, whatever has happened locally: the row standing for
/// that path learns it in any case. `None` when there is no such row.
pub(super) fn record_upload(
    db: &LocalDb, root_id: &str, path: &str, sent: &InFlight, hash: &[u8], version: i64,
) -> Result<Option<Recorded>> {
    let _gate = db.gate();
    let newer = sent.newer(db, root_id)?;
    // Deleted while it was on its way: the delete means what has just arrived.
    for (i, op) in newer.iter().enumerate() {
        if op.is_delete && !op.is_dir && unfollow(&newer[..i], &op.from_path) == path {
            db.set_move_version(op.id, version)?;
        }
    }
    let Some(now) = stands_at(&newer, path) else { return Ok(None) };
    // A new file, renamed or deleted on its way there: no move or delete was
    // journaled for it, as the server did not have it then.
    if now == path && sent.unknown && !hash.is_empty() {
        if let Some(recorded) = left_behind(db, root_id, path, sent, hash, version)? {
            return Ok(recorded);
        }
    }
    let Some(row) = db.get_file(root_id, &now)? else { return Ok(None) };
    // In sync only if the file there is still the one sent, as it was staged.
    // A row the journal has taken elsewhere may be another file's than the one
    // sent: that of a file renamed away while the new one was not staged yet.
    let anothers = now != path
        && sent.identity.is_some()
        && row.file_identity.is_some()
        && row.file_identity != sent.identity;
    let clean = !anothers
        && super::predicates::should_persist_upload_result(db, root_id, &now)
        && arrived_at(db, root_id, path, sent)?.as_deref() == Some(now.as_str())
        && (sent.staged.is_none() || sent.staged == Some((row.size, row.mtime)));
    if clean {
        db.set_synced_with_version(root_id, &now, hash, version)?;
        if let Some(identity) = &sent.identity {
            db.set_file_identity(root_id, &now, identity)?;
        }
    } else {
        db.set_server_state(root_id, &now, hash, version)?;
    }
    Ok(Some(Recorded { path: now, clean }))
}

/// The first upload of a file has been answered and the file is not at `path`
/// any more. Found again, by its identity, as another new file, the server moves
/// its copy there. Gone altogether, the copy is deleted: nothing here stands for
/// it, and it would come back with the next pull. `None` when neither applies,
/// else what [`record_upload`] is to return.
fn left_behind(
    db: &LocalDb, root_id: &str, path: &str, sent: &InFlight, hash: &[u8], version: i64,
) -> Result<Option<Option<Recorded>>> {
    let Some(identity) = sent.identity.as_deref() else { return Ok(None) };
    let Some(root) = db.list_sync_roots()?.into_iter().find(|r| r.id == root_id) else { return Ok(None) };
    // A row the server has never had anything for may be another file's by
    // now, one that is gone from here as well.
    let row = db.get_file(root_id, path)?;
    let own = row.as_ref().is_some_and(|r| r.file_identity.as_deref() == Some(identity));
    if row_abs(db, &root, path)?.try_exists()? || row.as_ref().is_some_and(|r| !own && !never_sent(r)) {
        return Ok(None);
    }
    let mut found = Vec::new();
    for other in db.list_rows_by_identity(root_id, identity)? {
        let abs = row_abs(db, &root, &other.path)?;
        if other.path != path
            && never_sent(&other)
            && crate::identity::read(&abs).is_ok_and(|now| now == identity)
        {
            found.push(other);
        }
    }
    let (size, mtime) = sent.staged.unwrap_or_default();
    // The row the server's copy belongs to, for the journal to take from.
    let enter = |size, mtime| -> Result<()> {
        db.upsert_file(root_id, path, size, mtime, hash, SyncStatus::Pending, None)?;
        db.clear_file_identity(root_id, path)?;
        db.set_server_state(root_id, path, hash, version)?;
        Ok(())
    };
    match found.as_slice() {
        [there] => {
            let clean = sent.staged == Some((there.size, there.mtime));
            db.delete_file_record(root_id, &there.path)?;
            enter(size, mtime)?;
            db.set_file_identity(root_id, path, identity)?;
            db.record_move(root_id, path, &there.path, false, true)?;
            if clean {
                db.set_synced_with_version(root_id, &there.path, hash, version)?;
            } else {
                db.set_staged_metadata(root_id, &there.path, there.size, there.mtime)?;
                db.set_status(root_id, &there.path, SyncStatus::Pending)?;
            }
            info!("renamed while it was uploaded: {path} → {}", there.path);
            Ok(Some(Some(Recorded { path: there.path.clone(), clean })))
        }
        // Without a row at all, or it flows on as the delete it is.
        [] if !own => {
            enter(size, mtime)?;
            db.record_replaced(root_id, path, version, true, || Ok(true))?;
            info!("deleted while it was uploaded: {path}");
            Ok(Some(None))
        }
        _ => Ok(None),
    }
}

/// The server has answered the delete of `path`: drop its row, unless the path
/// has been given to another file meanwhile.
pub(super) fn forget_deleted(db: &LocalDb, root: &SyncRootEntry, path: &str, sent: &InFlight) -> Result<()> {
    let _gate = db.gate();
    if sent.newer(db, &root.id)?.iter().any(|o| !o.is_delete && under(path, &o.to_path)) {
        return Ok(());
    }
    // A folder's delete takes what is below it along on the server: whatever
    // turned up there while it was asked for has to be sent again.
    for row in db.list_rows_under(&root.id, path)? {
        if row_abs(db, root, &row.path)?.try_exists()? {
            db.reset_to_new(&root.id, &row.path)?;
        }
    }
    // A file there again: what the row knows of the server's copy is void.
    if row_abs(db, root, path)?.try_exists()? {
        db.reset_to_new(&root.id, path)
    } else {
        db.delete_file_record(&root.id, path)
    }
}

/// Take over the version the server has for the row at `rel`, when what it
/// answers is that very file with the content the row knows. A version lost on
/// the way would otherwise keep the file from ever opening. The caller holds
/// the gate.
fn adopt_version(db: &LocalDb, root_id: &str, rel: &str, stat: &FileStatEntry) -> Result<bool> {
    let Some(row) = db.get_file(root_id, rel)? else { return Ok(false) };
    let same = stat.found
        && !stat.is_deleted
        && !row.is_dir
        && stat.server_version >= 0
        && row.server_version != stat.server_version
        && db.server_file_id(root_id, rel)?.as_deref() == Some(stat.id.as_str())
        && row.server_hash.is_some_and(|h| hex::encode(h) == stat.content_hash);
    if same {
        info!("'{rel}' is version {} on the server, not {}", stat.server_version, row.server_version);
        db.set_server_version(root_id, rel, stat.server_version)?;
    }
    Ok(same)
}

/// [`adopt_version`] for the file the server has at `server_path`, asked for
/// while opening it.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn heal_version(db: &LocalDb, server_root_id: &str, server_path: &str, stat: &FileStatEntry) -> bool {
    let _gate = db.gate();
    let roots = db.list_sync_roots().unwrap_or_default();
    let Some(root) = roots.iter().find(|r| r.server_root_id == server_root_id) else { return false };
    let Ok(ops) = db.list_moves(&root.id) else { return false };
    let owed: Vec<MoveOp> = ops.into_iter().filter(|o| !o.remote_done).collect();
    adopt_version(db, &root.id, &follow(&owed, server_path), stat).unwrap_or(false)
}

/// After a folder move of our own has come back through the feed: bring rows
/// below it that still carry an older version up to date.
pub(super) async fn heal_moved_versions(
    db: &LocalDb, api: &AuthedApi, root: &SyncRootEntry, dir: &str,
) -> Result<()> {
    let mut paths = Vec::new();
    for row in db.list_rows_under(&root.id, dir)? {
        if !row.is_dir && row.sync_status == SyncStatus::Synced && row.server_hash.is_some()
            && db.server_file_id(&root.id, &row.path)?.is_some()
        {
            paths.push(row.path);
        }
    }
    for chunk in paths.chunks(super::RETRY_STAT_BATCH_SIZE) {
        let stats = stat(api, root, chunk).await?;
        let _gate = db.gate();
        if has_remote_work(db, &root.id) {
            break;
        }
        for entry in &stats {
            adopt_version(db, &root.id, &entry.path, entry)?;
        }
    }
    Ok(())
}

// ─── Carrying moves to the server ─────────────────────────────────────────────

/// Where `path` is after the moves in `ops`.
fn follow(ops: &[MoveOp], path: &str) -> String {
    let mut current = path.to_string();
    for op in ops.iter().filter(|o| !o.is_delete) {
        if under(&current, &op.from_path) {
            current = format!("{}{}", op.to_path, &current[op.from_path.len()..]);
        }
    }
    current
}

/// Where the file at `path` ends up after `later`: its path, or, when one of
/// them deletes it (a move replaced it in turn), the version that delete sends.
/// Past such a delete the path belongs to another file.
fn fate(later: &[MoveOp], path: &str) -> std::result::Result<String, i64> {
    let mut current = path.to_string();
    for op in later {
        if op.is_delete {
            if !op.is_dir && op.from_path == current {
                return Err(op.version);
            }
        } else if under(&current, &op.from_path) {
            current = format!("{}{}", op.to_path, &current[op.from_path.len()..]);
        }
    }
    Ok(current)
}

/// `path` in the form in which two spellings of one local path are equal,
/// with or without a drive letter.
fn comparable(path: &str) -> String {
    let path: String = path.replace('\\', "/").nfc().collect::<String>().to_lowercase();
    match path.split_once(':') {
        Some((drive, rest)) if drive.len() == 1 => rest.to_string(),
        _ => path,
    }
}

/// The server path of `on_disk`, spelled as given, if it is below `root`.
fn below(root: &str, on_disk: &str) -> Option<String> {
    let (root, on_disk) = (comparable(root), on_disk.replace('\\', "/"));
    let mut rest = on_disk.split('/').filter(|c| !c.is_empty());
    if on_disk.split_once(':').is_some_and(|(drive, _)| drive.len() == 1) {
        rest.next();
    }
    for part in root.split('/').filter(|c| !c.is_empty()) {
        if comparable(rest.next()?) != part {
            return None;
        }
    }
    let rest: Vec<&str> = rest.collect();
    (!rest.is_empty()).then(|| format!("/{}", rest.join("/")))
}

/// `path` before the moves in `ops` happened.
fn unfollow(ops: &[MoveOp], path: &str) -> String {
    let mut current = path.to_string();
    for op in ops.iter().rev().filter(|o| !o.is_delete) {
        if under(&current, &op.to_path) {
            current = format!("{}{}", op.from_path, &current[op.to_path.len()..]);
        }
    }
    current
}

/// What to download when Windows asks for the content of a placeholder whose
/// stored path is `blob`, and the version to pin it to. `None` when two files
/// could be meant; failing then beats delivering the other one's content.
/// `blob` and `on_disk` may each be empty when Windows reported none.
///
/// The file being read (`file_id`) decides before the stored path, which may be
/// stale or have been written for another file: its row's content, or nothing.
/// The server has the file where the finished journal entries put it, the row
/// stands where all entries put it. A new file may carry the old name by now,
/// with a row of its own: the row whose identity matches the file being read
/// (`file_id`) decides, else where that file is (`on_disk`).
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn hydration_target(
    db: &LocalDb, server_root_id: &str, blob: &str, on_disk: &str, file_id: i64,
) -> Option<(String, Option<i64>)> {
    let row = |path: &str| db.get_file_by_server_path(server_root_id, path).ok().flatten();
    let pinned = |path: &str| row(path).and_then(|r| crate::cloud_files::pinnable_version(r.server_version));
    let root = db.list_sync_roots().unwrap_or_default().into_iter()
        .find(|r| r.server_root_id == server_root_id);
    let ops = match &root {
        Some(root) => db.list_moves(&root.id).unwrap_or_default(),
        None => Vec::new(),
    };
    let finished: Vec<MoveOp> = ops.iter().filter(|o| o.remote_done).cloned().collect();
    // No stored path: only the location can name the file, and not while a
    // move there is still owed.
    let located;
    let blob = if blob.is_empty() {
        located = below(&root.as_ref()?.local_path, on_disk)?;
        if is_held(&held_paths(db, &root.as_ref()?.id).ok()?, &located) {
            return None;
        }
        located.as_str()
    } else {
        blob
    };
    let (now, on_server) = (follow(&ops, blob), follow(&finished, blob));
    // NTFS: the low half of the 128-bit id is the id the callback reports.
    let is_read = |r: &LocalFile| {
        r.file_identity.as_deref().and_then(|id| id.get(8..16)) == Some(&file_id.to_le_bytes())
    };
    let is_at = |rel: &str| root.as_ref()
        .is_some_and(|root| comparable(on_disk) == comparable(&format!("{}{rel}", root.local_path)));
    let named = row(&now);
    let settled = named.as_ref().is_some_and(is_read)
        && (on_disk.is_empty() || is_at(blob) || is_at(&now));
    if let Some(root) = root.as_ref().filter(|_| file_id != 0 && !settled) {
        let owed: Vec<MoveOp> = ops.iter().filter(|o| !o.remote_done).cloned().collect();
        let of_row = |r: &LocalFile| {
            Some((unfollow(&owed, &r.path), crate::cloud_files::pinnable_version(r.server_version)))
        };
        let mut own = db.list_rows_by_file_id(&root.id, file_id).ok()?;
        own.retain(|r| !r.is_dir && server_known(r));
        // A replaced or moved file may be on two rows for a moment.
        if own.len() > 1 && own.iter().any(|r| is_at(&r.path)) {
            own.retain(|r| is_at(&r.path));
        }
        if own.len() > 1 {
            own.retain(|r| !matches!(r.sync_status, SyncStatus::Disappeared | SyncStatus::PendingDelete));
        }
        match own.as_slice() {
            [own] => return of_row(own),
            // No row knows the file being read.
            [] if !on_disk.is_empty() && !is_at(blob) && !is_at(&now) => {
                let here = below(&root.local_path, on_disk)
                    .and_then(|rel| db.get_file(&root.id, &rel).ok().flatten())
                    .filter(|r| !r.is_dir && server_known(r));
                match (&named, here) {
                    // The stored path names another file's row.
                    (Some(named), _) if named.file_identity.is_some() => return None,
                    // Two files without an identity: either could be meant.
                    (Some(_), Some(here)) if here.file_identity.is_none() => return None,
                    // The stored path names nothing: the row where the file stands.
                    (None, Some(here)) if now == blob => {
                        return if here.file_identity.is_none() { of_row(&here) } else { None };
                    }
                    _ => {}
                }
            }
            [] => {}
            _ => return None,
        }
    }
    let unmoved = || Some((blob.to_string(), pinned(blob)));
    if root.is_none() || (now == blob && on_server == blob) { return unmoved() }

    let moved = || Some((on_server.clone(), pinned(&now)));

    if row(&now).as_ref().is_some_and(is_read) {
        return moved();
    }
    let reused = if now == blob { None } else { row(blob) };
    match reused {
        None => moved(),
        Some(other) if is_read(&other) => unmoved(),
        Some(_) if is_at(&now) => moved(),
        Some(_) if is_at(blob) => unmoved(),
        Some(_) => None,
    }
}

/// Paths whose uploads and deletes must wait for the journal.
pub(super) fn held_paths(db: &LocalDb, root_id: &str) -> Result<Vec<String>> {
    let ops = db.list_moves(root_id)?;
    let mut held = Vec::new();
    for (i, op) in ops.iter().enumerate().filter(|(_, o)| !o.remote_done) {
        held.push(op.from_path.clone());
        if !op.is_delete {
            held.push(follow(&ops[i + 1..], &op.to_path));
        }
    }
    Ok(held)
}

pub(super) fn is_held(held: &[String], path: &str) -> bool {
    held.iter().any(|h| under(path, h))
}

/// Whether a move noticed since a batch was picked holds `path` back: the
/// server has yet to hear of it, and would carry what is sent there now along.
pub(super) fn now_held(db: &LocalDb, root_id: &str, path: &str) -> bool {
    held_paths(db, root_id).map_or(true, |held| is_held(&held, path))
}

/// Whether the server still has to hear of a move. Pulling before that would
/// apply server state to rows that already stand at their new paths.
pub(super) fn has_remote_work(db: &LocalDb, root_id: &str) -> bool {
    db.list_moves(root_id).map_or(true, |ops| ops.iter().any(|o| !o.remote_done))
}

/// Run blocking filesystem work off the async workers. The hydration callback
/// runs on the same runtime, so a worker stuck in a Cloud Files call can starve
/// the very download that call is waiting for.
pub(super) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(work).await?
}

/// The server answered, and its answer leaves the journal entry where it is.
#[derive(Debug)]
struct Refused(String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

/// Refusals after which a journal entry is given up.
const MAX_REFUSALS: u32 = 5;

/// Drop the journal entry `op`, losing nothing. The server keeps the file where
/// it has it.
fn give_up(db: &LocalDb, root: &SyncRootEntry, op: &MoveOp) -> Result<()> {
    let _gate = db.gate();
    let later = &later_than(db, &root.id, op)?;
    // A delete nobody could verify: the server keeps the file, and the pull
    // brings it back.
    if op.is_delete {
        db.delete_move(op.id)?;
        return db.record_failed_server_change(&root.id, &op.from_path, "a delete that could not be verified", 0);
    }
    let owed: Vec<&MoveOp> = later.iter().filter(|o| !o.remote_done).collect();
    // The same file moves on later: let that move start where the server has it.
    let next = owed.iter().find(|o| o.from_path == op.to_path || (!o.is_delete && o.to_path == op.to_path));
    if let Some(next) = next.filter(|n| n.from_path == op.to_path) {
        let moved = MoveOp { from_path: op.from_path.clone(), ..(*next).clone() };
        return if !moved.is_delete && moved.from_path == moved.to_path {
            db.rewrite_moves(&root.id, &[], &[op.id, moved.id], None)
        } else {
            db.rewrite_moves(&root.id, &[moved], &[op.id], None)
        };
    }

    let current = fate(later, &op.to_path).unwrap_or_default();
    if current.is_empty() {
        return db.delete_move(op.id);
    }
    // Take the rename back where nothing stands in the way: disk, rows and
    // server agree again.
    let (here, back) = (row_abs(db, root, &current)?, row_abs(db, root, &op.from_path)?);
    let free = !owed.iter().any(|o| overlaps(&o.from_path, &op.from_path) || overlaps(&o.to_path, &op.from_path))
        && !overlaps(&op.from_path, &current)
        && db.get_file(&root.id, &op.from_path)?.is_none()
        && !back.try_exists()?
        && here.try_exists()?;
    if free {
        if let Some(parent) = back.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::rename(&here, &back)?;
        db.record_move(&root.id, &current, &op.from_path, op.is_dir, false)?;
        return db.delete_move(op.id);
    }
    abandon(db, root, op, &current)?;
    // The pull is past it: fetch what the server has at the old path.
    db.record_failed_server_change(&root.id, &op.from_path, "a local move the server refuses", 0)
}

/// Whether what the server has at `from` is the file of the row at `current`,
/// as far as the row knows its own.
async fn source_is_ours(
    db: &LocalDb, api: &AuthedApi, root: &SyncRootEntry, from: &str, current: &str,
) -> Result<bool> {
    let Some(row) = db.get_file(&root.id, current)? else { return Ok(true) };
    let id = db.server_file_id(&root.id, current)?;
    let hash = row.server_hash.map(hex::encode);
    if id.is_none() && hash.is_none() {
        return Ok(true);
    }
    let dir = match parent_and_name(from).0 {
        "" => "/",
        dir => dir,
    };
    let wanted: String = from.nfc().collect();
    let mut cursor = String::new();
    loop {
        let page = api
            .call(|snap| {
                let cursor = &cursor;
                async move { snap.list_dir(&root.server_root_id, dir, cursor, root.is_mount()).await }
            })
            .await?;
        if let Some(entry) = page.entries.iter().find(|e| !e.is_dir && e.path.nfc().eq(wanted.chars())) {
            return Ok(id.as_ref() == Some(&entry.id) || hash.as_ref() == Some(&entry.content_hash));
        }
        if page.next_cursor.is_empty() {
            return Ok(false);
        }
        cursor = page.next_cursor;
    }
}

/// Send the owed operations in order, stopping at the first that has to be
/// retried, then re-point the placeholders of everything that moved.
pub(super) async fn execute_moves(
    db: &Arc<LocalDb>, api: &AuthedApi, fs: &Arc<dyn LocalFs>, root: &SyncRootEntry,
) -> Result<()> {
    loop {
        let ops = db.list_moves(&root.id)?;
        let Some(i) = ops.iter().position(|o| !o.remote_done) else { break };
        let op = &ops[i];
        if let Err(e) = execute_one(db, api, fs, root, op).await {
            // Offline and server errors are waited out. An entry the server
            // keeps refusing is given up, or it would hold the pull for ever.
            if e.is::<Refused>() && db.count_refusal(op.id) >= MAX_REFUSALS {
                warn!("server move '{}' → '{}' given up: {e:#}", op.from_path, op.to_path);
                let (db, root, op) = (db.clone(), root.clone(), op.clone());
                blocking(move || give_up(&db, &root, &op)).await?;
                continue;
            }
            warn!("server move '{}' → '{}' has to be retried: {e:#}", op.from_path, op.to_path);
            return Ok(());
        }
    }

    let (db, fs, root) = (db.clone(), fs.clone(), root.clone());
    blocking(move || retarget_finished(&db, &*fs, &root)).await
}

/// Point the placeholders of finished moves at their new paths.
/// Sends nothing, so read-only roots run it too. An entry stays
/// until all of its placeholders took it: the hydration callback resolves a
/// stale path through it. A finished entry blocks neither pull nor uploads and
/// is retried once per cycle.
pub(super) fn retarget_finished(db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry) -> Result<()> {
    // Marked once the gate is free again: a renamed file has lost its mark, and
    // is read before it gets it back.
    let mut marks: Vec<(PathBuf, String)> = Vec::new();
    for entry in db.list_moves(&root.id)? {
        // No move is recorded between reading where the rows are and dropping
        // the entry that leads there.
        let _gate = db.gate();
        let ops = db.list_moves(&root.id)?;
        let Some(i) = ops.iter().position(|o| o.id == entry.id) else { continue };
        let op = &ops[i];
        if !op.remote_done {
            continue;
        }
        if op.is_delete {
            db.delete_move(op.id)?;
            continue;
        }
        let target = follow(&ops[i + 1..], &op.to_path);
        let mut rows = db.list_rows_under(&root.id, &target)?;
        rows.extend(db.get_file(&root.id, &target)?);
        let mut complete = true;
        for row in rows {
            let abs = row_abs(db, root, &row.path)?;
            if !abs.try_exists()? {
                continue;
            }
            // Another row's file has taken the path meanwhile: written onto
            // it, this row's path would make it open as this row's content.
            // The entry stays until the rows have caught up.
            if !row.is_dir
                && is_other_file(fs, &row, &abs)
                && is_other_rows_file(db, fs, &root.id, &abs, &row.path)
            {
                complete = false;
                continue;
            }
            let in_sync = may_mark_in_sync(fs, &row, &abs);
            let repointed = fs.retarget_placeholder(&abs, &row.path, false).and_then(|()| {
                if in_sync && row.is_dir { mark_in_place(db, fs, &root.id, &abs, &row) } else { Ok(()) }
            });
            if in_sync && !row.is_dir && repointed.is_ok() {
                marks.push((abs.clone(), row.path.clone()));
            }
            if let Err(e) = repointed {
                warn_once(&abs, || {
                    warn!("cannot update the placeholder identity of '{}': {e:#}", row.path)
                });
                complete = false;
            }
        }
        if complete {
            db.delete_move(op.id)?;
        }
    }
    mark_all(db, fs, &root.id, marks);
    Ok(())
}

async fn send_move(
    api: &AuthedApi, root: &SyncRootEntry, from: &str, to: &str, version: i64,
) -> Result<MoveOutcome> {
    api.call(|snap| async move {
        snap.move_file(&root.server_root_id, from, to, version, root.is_mount()).await
    })
    .await
}

async fn stat(api: &AuthedApi, root: &SyncRootEntry, paths: &[String]) -> Result<Vec<FileStatEntry>> {
    api.call_client(|c| async move {
        c.read().await.stat_files(&root.server_root_id, root.is_mount(), paths).await
    })
    .await
}

fn live<'a>(stats: &'a [FileStatEntry], path: &str) -> Option<&'a FileStatEntry> {
    stats.iter().find(|s| s.path == path && s.found && !s.is_deleted)
}

/// Whether the server has nothing but folders below `dir`.
async fn server_folder_is_empty(api: &AuthedApi, root: &SyncRootEntry, dir: &str) -> Result<bool> {
    let mut folders = vec![dir.to_string()];
    while let Some(folder) = folders.pop() {
        let mut cursor = String::new();
        loop {
            let page = api
                .call(|snap| {
                    let (folder, cursor) = (&folder, &cursor);
                    async move { snap.list_dir(&root.server_root_id, folder, cursor, root.is_mount()).await }
                })
                .await?;
            for entry in page.entries {
                if !entry.is_dir {
                    return Ok(false);
                }
                folders.push(entry.path);
            }
            if page.next_cursor.is_empty() {
                break;
            }
            cursor = page.next_cursor;
        }
    }
    Ok(true)
}

/// The files the server has below `dir`.
async fn server_files(api: &AuthedApi, root: &SyncRootEntry, dir: &str) -> Result<Vec<String>> {
    let mut folders = vec![dir.to_string()];
    let mut files = Vec::new();
    while let Some(folder) = folders.pop() {
        let mut cursor = String::new();
        loop {
            let page = api
                .call(|snap| {
                    let (folder, cursor) = (&folder, &cursor);
                    async move { snap.list_dir(&root.server_root_id, folder, cursor, root.is_mount()).await }
                })
                .await?;
            for entry in page.entries {
                // Only what lies below: nothing here may be walked twice.
                if !under(&entry.path, &folder) || entry.path == folder {
                    continue;
                }
                if entry.is_dir {
                    folders.push(entry.path);
                } else {
                    files.push(entry.path);
                }
            }
            if page.next_cursor.is_empty() {
                break;
            }
            cursor = page.next_cursor;
        }
    }
    Ok(files)
}

/// Do the folder move `op` file by file, into a folder the server has already.
/// Safe to repeat: what has moved is no longer at the source. A name taken by
/// other content keeps both on the server; the pull brings ours back to where
/// it still is.
async fn merge_on_server(db: &Arc<LocalDb>, api: &AuthedApi, root: &SyncRootEntry, op: &MoveOp) -> Result<()> {
    let sources = server_files(api, root, &op.from_path).await?;
    let targets: Vec<String> = sources.iter()
        .filter_map(|path| rebased(path, &op.from_path, &op.to_path))
        .collect();
    let paths: Vec<String> = sources.iter().chain(&targets).cloned().collect();
    let mut stats = Vec::new();
    for chunk in paths.chunks(500) {
        stats.extend(stat(api, root, chunk).await?);
    }
    let mut left = Vec::new();
    for (from, to) in sources.iter().zip(&targets) {
        let Some(source) = live(&stats, from) else { continue };
        match live(&stats, to) {
            None => match send_move(api, root, from, to, source.server_version).await? {
                MoveOutcome::Moved | MoveOutcome::NotFound => {}
                other => return Err(Refused(format!("'{from}' cannot be moved: {other:?}")).into()),
            },
            Some(there) if there.content_hash == source.content_hash => {
                api.call(|snap| async move {
                    snap.delete_file(&root.server_root_id, from, source.server_version, root.is_mount()).await
                })
                .await?;
                left.push((from.clone(), to.clone(), Some(there.clone())));
            }
            Some(_) => left.push((from.clone(), to.clone(), None)),
        }
    }
    moved_on_server(db, &root.id, op)?;
    {
        let _gate = db.gate();
        let later = db.list_moves(&root.id)?;
        for (from, to, identical) in left {
            let here = follow(&later, &to);
            let Some(row) = db.get_file(&root.id, &here)? else { continue };
            match identical {
                Some(there) => {
                    if let Some(hash) = &row.server_hash {
                        db.set_server_state(&root.id, &here, hash, there.server_version)?;
                    }
                }
                None => {
                    if row_abs(db, root, &here)?.is_file() && !crate::cloud_files::is_dehydrated(&row_abs(db, root, &here)?) {
                        db.reset_to_new(&root.id, &here)?;
                    } else {
                        db.delete_file_record(&root.id, &here)?;
                    }
                    db.record_failed_server_change(&root.id, &from, "name taken in the folder merged into", 0)?;
                    db.record_failed_server_change(&root.id, &to, "name taken in the folder merged into", 0)?;
                }
            }
        }
        // Empty folders among them are made anew where they are now.
        let current = follow(&later, &op.to_path);
        for row in db.list_rows_under(&root.id, &current)?.into_iter().filter(|r| r.is_dir) {
            db.set_status(&root.id, &row.path, SyncStatus::Pending)?;
        }
    }
    if server_folder_is_empty(api, root, &op.from_path).await? {
        // Best effort: an empty folder left behind costs nothing.
        let from = &op.from_path;
        let _ = api
            .call(|snap| async move { snap.delete_file(&root.server_root_id, from, -1, root.is_mount()).await })
            .await;
    }
    Ok(())
}

/// The journal after `op`, as it is now.
fn later_than(db: &LocalDb, root_id: &str, op: &MoveOp) -> Result<Vec<MoveOp>> {
    Ok(db.list_moves(root_id)?.into_iter().filter(|o| o.id > op.id).collect())
}

/// Where the entry `op` moves is by now (empty: replaced or deleted since), and
/// its row there.
fn moved_entry(db: &LocalDb, root_id: &str, op: &MoveOp) -> Result<(String, std::result::Result<Option<LocalFile>, i64>)> {
    let _gate = db.gate();
    let later = later_than(db, root_id, op)?;
    match fate(&later, &op.to_path) {
        // Another file moved onto it since: the row there is that one's.
        Ok(current) if unfollow(&later, &current) != op.to_path => Ok((String::new(), Ok(None))),
        Ok(current) => {
            let row = db.get_file(root_id, &current)?;
            Ok((current, Ok(row)))
        }
        Err(replaced) => Ok((String::new(), Err(replaced))),
    }
}

/// The server has performed `op`: raise the versions of what it took along,
/// wherever that is by now, and finish the entry.
fn moved_on_server(db: &LocalDb, root_id: &str, op: &MoveOp) -> Result<()> {
    let _gate = db.gate();
    let later = later_than(db, root_id, op)?;
    // Whether what is at `path` after the first `k` later moves came with `op`.
    let carried = |k: usize, path: &str| under(&unfollow(&later[..k], path), &op.to_path);
    // Where to look: the entry itself, and whatever was moved out of it since.
    let mut places: Vec<String> = fate(&later, &op.to_path).into_iter().collect();
    for (k, o) in later.iter().enumerate().filter(|(_, o)| !o.is_delete) {
        if op.is_dir && carried(k, &o.from_path) {
            places.push(follow(&later[k + 1..], &o.to_path));
        }
    }
    let mut rows = BTreeSet::new();
    for place in places {
        let mut found = db.list_rows_under(root_id, &place)?;
        found.extend(db.get_file(root_id, &place)?);
        rows.extend(found.into_iter().map(|r| r.path).filter(|p| carried(later.len(), p)));
    }
    // Deletes recorded for them carry the version from before. A path deleted
    // once is another file's from then on.
    let mut gone = HashSet::new();
    let deletes: Vec<i64> = later.iter().enumerate()
        .filter(|(k, o)| o.is_delete && !o.is_dir && carried(*k, &o.from_path))
        .filter(|(k, o)| gone.insert(unfollow(&later[..*k], &o.from_path)))
        .map(|(_, o)| o.id)
        .collect();
    db.complete_move(op.id, &rows.into_iter().collect::<Vec<_>>(), &deletes)
}

/// One journal entry. `Err` keeps it for the next cycle.
async fn execute_one(
    db: &Arc<LocalDb>, api: &AuthedApi, fs: &Arc<dyn LocalFs>, root: &SyncRootEntry, op: &MoveOp,
) -> Result<()> {
    if op.is_delete {
        // The delete of a folder takes everything in it along.
        if op.is_dir && !server_folder_is_empty(api, root, &op.from_path).await? {
            info!("'{}' still holds files on the server, left as it is", op.from_path);
            return db.finish_move(op.id);
        }
        if !op.is_dir {
            let (db_blk, fs, root_blk, entry) = (db.clone(), fs.clone(), root.clone(), op.clone());
            match blocking(move || spare_replaced(&db_blk, &*fs, &root_blk, &entry)).await? {
                Delete::Send => {}
                Delete::Spared => return Ok(()),
                Delete::Unknown => {
                    return Err(Refused(format!("cannot tell whether '{}' is still here", op.from_path)).into());
                }
            }
        }
        // A refused delete keeps the server's newer file; the move that
        // follows then finds the destination occupied.
        api.call(|snap| async move {
            snap.delete_file(&root.server_root_id, &op.from_path, op.version, root.is_mount()).await
        })
        .await?;
        return db.finish_move(op.id);
    }

    let mut version = match moved_entry(db, &root.id, op)?.1 {
        Ok(row) => row.filter(|r| !r.is_dir).map_or(-1, |r| r.server_version),
        Err(replaced) => replaced,
    };
    let mut source_gone = false;
    // Without If-Match the server answers an occupied destination with a
    // conflict copy, again on every attempt. Ask for the version first.
    if !op.is_dir && version < 0 {
        let stats = stat(api, root, std::slice::from_ref(&op.from_path)).await?;
        match live(&stats, &op.from_path) {
            Some(source) => version = source.server_version,
            // Only a path with no record is certainly gone: an older server
            // may answer with a tombstone lying beside the live file. The move
            // itself tells.
            None => source_gone = !stats.iter().any(|s| s.found),
        }
    }
    let outcome = if source_gone {
        MoveOutcome::NotFound
    } else {
        send_move(api, root, &op.from_path, &op.to_path, version).await?
    };
    match outcome {
        MoveOutcome::Moved => {
            info!("server move: {} → {}", op.from_path, op.to_path);
            moved_on_server(db, &root.id, op)
        }
        // Given up only while the server answers other requests: an outage
        // must not cost a move.
        MoveOutcome::ServerFault(status) => {
            let paths = [op.from_path.clone(), op.to_path.clone()];
            let stats = stat(api, root, &paths).await?;
            if db.count_refusal(op.id) < MAX_REFUSALS {
                anyhow::bail!("move file: HTTP {status}");
            }
            warn!("server keeps failing on the move '{}' → '{}' (HTTP {status})", op.from_path, op.to_path);
            let taken = live(&stats, &op.to_path).is_some()
                || (op.is_dir && !server_files(api, root, &op.to_path).await.unwrap_or_default().is_empty());
            match (taken, op.is_dir) {
                (true, true) => merge_on_server(db, api, root, op).await,
                (true, false) => set_aside(db, api, root, op).await,
                (false, _) => {
                    let (db, root, op) = (db.clone(), root.clone(), op.clone());
                    blocking(move || give_up(&db, &root, &op)).await
                }
            }
        }
        MoveOutcome::Rejected(status) => {
            warn!("server refuses the move '{}' → '{}' (HTTP {status})", op.from_path, op.to_path);
            abandon_off_worker(db, root, op).await
        }
        outcome @ (MoveOutcome::Conflict { .. } | MoveOutcome::NotFound) => {
            if let MoveOutcome::Conflict { server_version, current_path, conflict_path } = &outcome {
                warn!(
                    "server move '{}' → '{}': conflict at version {server_version} of \
                     '{current_path}', copy {conflict_path:?}",
                    op.from_path, op.to_path,
                );
            } else {
                warn!("server move '{}' → '{}': source not found", op.from_path, op.to_path);
            }
            let stats = stat(api, root, &[op.from_path.clone(), op.to_path.clone()]).await?;
            let (source, there) = (live(&stats, &op.from_path), live(&stats, &op.to_path));
            if matches!(outcome, MoveOutcome::NotFound) {
                let (current, row) = moved_entry(db, &root.id, op)?;
                let row = row.ok().flatten();
                // Done already (the answer to an earlier attempt was lost),
                // or the source is gone.
                let done = there.is_some_and(|there| {
                    op.is_dir
                        || row.as_ref().is_some_and(|r| {
                            r.server_hash.as_ref().is_some_and(|h| hex::encode(h) == there.content_hash)
                        })
                });
                if !done && !current.is_empty() {
                    return abandon_off_worker(db, root, op).await;
                }
                return moved_on_server(db, &root.id, op);
            }
            // The destination has content of its own. Where the folder here
            // holds all of it already, the two are one: entry by entry, not
            // under a second name.
            if op.is_dir {
                // No listing, e.g. a file stands there: judged by the stat.
                let theirs = server_files(api, root, &op.to_path).await.unwrap_or_default();
                if !theirs.is_empty() {
                    let current = moved_entry(db, &root.id, op)?.0;
                    let one = !current.is_empty()
                        && theirs.iter().all(|path| rebased(path, &op.to_path, &current)
                            .and_then(|here| row_abs(db, root, &here).ok())
                            .is_some_and(|abs| abs.is_file()));
                    return if one {
                        merge_on_server(db, api, root, op).await
                    } else {
                        set_aside(db, api, root, op).await
                    };
                }
            }
            // A deleted answer for the destination may hide a live file.
            let hidden = stats.iter().any(|s| s.path == op.to_path && s.found && s.is_deleted);
            let refused = |o: &MoveOutcome| hidden && matches!(o, MoveOutcome::Conflict { .. });
            // An older server may answer for the source with a tombstone lying
            // beside the live file. A refusal over the version then names the
            // current one.
            let mut version = source.map(|s| s.server_version);
            if let MoveOutcome::Conflict { server_version, current_path, conflict_path: None } = &outcome {
                if version.is_none()
                    && !op.is_dir
                    && *server_version >= 0
                    && current_path.nfc().eq(op.from_path.nfc())
                    && source_is_ours(db, api, root, &op.from_path, &moved_entry(db, &root.id, op)?.0).await?
                {
                    version = Some(*server_version);
                }
            }
            match (version, there) {
                (_, Some(_)) => set_aside(db, api, root, op).await,
                // Edited by someone else: a rename keeps their edit.
                (Some(version), None) => {
                    match send_move(api, root, &op.from_path, &op.to_path, version).await? {
                        // The pull brings the newer content to the new path.
                        MoveOutcome::Moved => db.finish_move(op.id),
                        other if refused(&other) => set_aside(db, api, root, op).await,
                        other => Err(Refused(format!("retry answered {other:?}")).into()),
                    }
                }
                (None, None) if refused(&outcome) => set_aside(db, api, root, op).await,
                (None, None) => Err(Refused("conflict, but neither path is taken".into()).into()),
            }
        }
    }
}

async fn abandon_off_worker(db: &Arc<LocalDb>, root: &SyncRootEntry, op: &MoveOp) -> Result<()> {
    let (db, root, op) = (db.clone(), root.clone(), op.clone());
    blocking(move || {
        let _gate = db.gate();
        let current = moved_entry(&db, &root.id, &op)?.0;
        abandon(&db, &root, &op, &current)
    })
    .await
}

/// The server will not perform this move. Local bytes go out as new files; an
/// online-only file stays as it is, and nothing is deleted.
fn abandon(db: &LocalDb, root: &SyncRootEntry, op: &MoveOp, current: &str) -> Result<()> {
    let mut rows = db.list_rows_under(&root.id, current)?;
    rows.extend(db.get_file(&root.id, current)?);
    // A file moved in from elsewhere is still the server's: its own move,
    // queued behind this one, brings it.
    let moving_in: Vec<String> = db
        .list_moves(&root.id)?
        .into_iter()
        .filter(|l| l.id > op.id && !l.is_delete && !l.is_dir && !under(&l.from_path, current))
        .map(|l| l.to_path)
        .collect();
    for row in rows {
        let abs = row_abs(db, root, &row.path)?;
        if !row.is_dir && !moving_in.contains(&row.path) && abs.is_file() && !crate::cloud_files::is_dehydrated(&abs) {
            db.reset_to_new(&root.id, &row.path)?;
        }
    }
    db.delete_move(op.id)
}

fn overlaps(a: &str, b: &str) -> bool {
    under(a, b) || under(b, a)
}

/// `path` with its leading `from` replaced by `to`, when it is under `from`.
fn rebased(path: &str, from: &str, to: &str) -> Option<String> {
    under(path, from).then(|| format!("{to}{}", &path[from.len()..]))
}

/// How the journal reads once the occupied destination of `op` is dropped
/// because a later operation takes our entry away from it again: the two become
/// one. Returns the entries to rewrite and the ids to remove.
///
/// `None` when the chain cannot be shortened, so it has to go through a free
/// name: no later operation starts exactly there, a folder above was moved
/// first, or one in between needs the old or new name to happen before.
fn fold(op: &MoveOp, later: &[MoveOp]) -> Option<(Vec<MoveOp>, Vec<i64>)> {
    let taken = op.to_path.as_str();
    let j = later.iter().position(|k| under(taken, &k.from_path))?;
    let next = &later[j];
    if next.from_path != taken {
        return None;
    }
    // Our file was replaced there: it is simply deleted where it still is.
    if next.is_delete {
        let delete = MoveOp {
            to_path: String::new(), is_delete: true, version: next.version, ..op.clone()
        };
        return Some((vec![delete], vec![next.id]));
    }
    let (from, to) = (op.from_path.as_str(), next.to_path.as_str());
    if from != to && overlaps(from, to) {
        return None;
    }
    let mut changed = Vec::new();
    for k in &later[..j] {
        let touches = |p: &str| overlaps(p, from) || overlaps(p, to);
        if touches(&k.from_path) || (!k.is_delete && touches(&k.to_path)) {
            return None;
        }
        let mut moved = k.clone();
        if let Some(path) = rebased(&k.from_path, taken, to) {
            moved.from_path = path;
        }
        if let Some(path) = rebased(&k.to_path, taken, to).filter(|_| !k.is_delete) {
            moved.to_path = path;
        }
        if moved != *k {
            changed.push(moved);
        }
    }
    if from == to {
        return Some((changed, vec![op.id, next.id]));
    }
    changed.push(MoveOp { to_path: to.to_string(), ..op.clone() });
    Some((changed, vec![next.id]))
}

/// The journal with `op` going to `free` instead. Also returns where our entry
/// is locally and where it belongs now, unless a later operation removed it.
fn redirect(op: &MoveOp, later: &[MoveOp], free: &str) -> (Vec<MoveOp>, Option<(String, String)>) {
    let mut changed = vec![MoveOp { to_path: free.to_string(), ..op.clone() }];
    let (mut old, mut new) = (op.to_path.clone(), free.to_string());
    let mut removed = false;
    for k in later {
        let mut moved = k.clone();
        if let Some(path) = rebased(&k.from_path, &old, &new) {
            moved.from_path = path;
        }
        if let Some(path) = rebased(&k.to_path, &old, &new).filter(|_| !k.is_delete) {
            moved.to_path = path;
        }
        if moved != *k {
            changed.push(moved.clone());
        }
        if k.is_delete {
            removed |= k.from_path == old;
        } else if let Some(path) = rebased(&old, &k.from_path, &k.to_path) {
            old = path;
            new = rebased(&new, &moved.from_path, &moved.to_path).unwrap_or(new);
        }
    }
    (changed, (!removed).then_some((old, new)))
}

/// Someone else occupies the destination. If a later operation moves our entry
/// on anyway, skip the stop there; otherwise give ours a free name next to it.
/// Theirs is fetched at the original one.
async fn set_aside(db: &Arc<LocalDb>, api: &AuthedApi, root: &SyncRootEntry, op: &MoveOp) -> Result<()> {
    let (db_blk, root_blk, entry) = (db.clone(), root.clone(), op.clone());
    if blocking(move || fold_away(&db_blk, &root_blk, &entry)).await? {
        return Ok(());
    }

    let (dir, name) = parent_and_name(&op.to_path);
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, format!(".{ext}")),
        _ => (name, String::new()),
    };
    for n in 2..100 {
        let free = format!("{dir}/{stem} ({n}){ext}");
        // A name without any history: a deleted answer may hide a live file.
        if stat(api, root, std::slice::from_ref(&free)).await?.iter().any(|s| s.found) {
            continue;
        }
        let (db_blk, root_blk, entry) = (db.clone(), root.clone(), op.clone());
        if blocking(move || take_name(&db_blk, &root_blk, &entry, &free)).await? {
            return Ok(());
        }
    }
    Err(Refused(format!("no free name for '{}'", op.to_path)).into())
}

/// Finished entries owe nothing and are not part of the chain.
fn owed_after(db: &LocalDb, root_id: &str, op: &MoveOp) -> Result<Vec<MoveOp>> {
    Ok(later_than(db, root_id, op)?.into_iter().filter(|o| !o.remote_done).collect())
}

/// The pull may already be past their entry: fetch it again.
fn fetch_theirs(db: &LocalDb, root_id: &str, op: &MoveOp) -> Result<()> {
    db.record_failed_server_change(root_id, &op.to_path, "destination of a local move", 0)
}

fn fold_away(db: &LocalDb, root: &SyncRootEntry, op: &MoveOp) -> Result<bool> {
    let _gate = db.gate();
    let Some((changed, removed)) = fold(op, &owed_after(db, &root.id, op)?) else { return Ok(false) };
    db.rewrite_moves(&root.id, &changed, &removed, None)?;
    fetch_theirs(db, &root.id, op)?;
    Ok(true)
}

/// Give the entry of `op` the name `free`, if nothing local stands in the way.
fn take_name(db: &LocalDb, root: &SyncRootEntry, op: &MoveOp, free: &str) -> Result<bool> {
    let _gate = db.gate();
    let later = owed_after(db, &root.id, op)?;
    if later.iter().any(|k| under(&k.from_path, free) || under(&k.to_path, free) && !k.is_delete) {
        return Ok(false);
    }
    let (changed, local) = redirect(op, &later, free);
    let local = local.filter(|(old, new)| old != new);
    if let Some((_, new)) = &local {
        if row_abs(db, root, new)?.try_exists()? || db.get_file(&root.id, new)?.is_some() {
            return Ok(false);
        }
    }
    warn!("'{}' is taken on the server — keeping ours as '{free}'", op.to_path);
    if let Some((old, new)) = &local {
        let (old, new) = (row_abs(db, root, old)?, row_abs(db, root, new)?);
        // Deleted locally in the meantime, or another file has been put there
        // and not been reported yet: only the journal and rows move.
        let own = db.get_file(&root.id, local.as_ref().map_or("", |(old, _)| old.as_str()))?
            .and_then(|r| r.file_identity)
            .is_none_or(|id| crate::identity::read(&old).is_ok_and(|at| at == id));
        if own && old.try_exists()? {
            std::fs::rename(&old, &new)?;
        }
    }
    db.rewrite_moves(&root.id, &changed, &[], local.as_ref().map(|(o, n)| (o.as_str(), n.as_str())))?;
    fetch_theirs(db, &root.id, op)?;
    Ok(true)
}
