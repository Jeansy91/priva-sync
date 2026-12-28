//! Telling what became of a file, and the last checks before a delete.

use std::path::Path;

use anyhow::Result;
use tracing::warn;
use unicode_normalization::UnicodeNormalization as _;

use crate::db::{LocalDb, LocalFile, MoveOp, SyncRootEntry, SyncStatus};

use super::{
    confirms, excluded, in_other_root, in_recycle_bin, is_other_rows_file, parent_and_name, row_abs, row_exists, row_stands, server_known, under,
};
use super::apply::{
    apply_move, content_arrived, holds_another_rows_file, lift, move_row, moved_with_folder, retire_arrived,
};
use super::content::{is_other_file, warn_broken};
use super::journal::{follow, unfollow};
use super::super::local_fs::{find, LocalFs, Location};
use super::super::paths::{relative_path, row_key, skip_linked_rel};

/// What became of the file of a row that is missing from its path.
#[derive(Debug, PartialEq, Eq)]
pub(in crate::sync) enum Verdict {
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

/// Where the file of `row` went. Reads only.
pub(in crate::sync) fn verdict(db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, row: &LocalFile) -> Result<Verdict> {
    let base = Path::new(&root.local_path);
    // Behind a link nothing of the sync folder stands.
    let stands = row_stands(db, root, &row.path)?;
    let occupied = row_exists(db, root, &row.path)?;
    let abs = stands.unwrap_or_else(|| base.join(row.path.trim_start_matches('/')));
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
                    } else if !row_exists(db, root, &child.path)? || confirms(fs, child, &found) {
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

/// Look up where the entry at `path` (server path `rel`, no row of its own)
/// came from, and record the move. `true` when it was one.
pub(in crate::sync) fn adopt(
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
        // A link at the old path, e.g. to the folder under its new name,
        // leaves nothing there: the row's file has moved.
        if let Some(old) = row_stands(db, root, &row.path)?.filter(|_| row_exists(db, root, &row.path).unwrap_or(true)) {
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
        let same_file = identity.is_some() && row.file_identity == identity && !row_exists(db, root, &row.path)?;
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

/// Settle every row that is missing from its path. Returns whether a full walk
/// is needed to decide some of them.
pub(in crate::sync) fn resolve_vacated(db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry) -> Result<bool> {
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
            // Behind a link now: forgotten, never deleted (ADR-0105). Unless
            // its file was moved away first: that is judged like any move.
            if skip_linked_rel(db, fs, &root.id, Path::new(&root.local_path), &row.path)?
                && db.get_file(&root.id, &row.path)?.is_none()
            {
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
pub(in crate::sync) fn may_delete(db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, row: &LocalFile) -> bool {
    let base = Path::new(&root.local_path);
    if skip_linked_rel(db, fs, &root.id, base, &row.path).unwrap_or(true) {
        return false;
    }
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
            && !row_exists(db, root, &free)?
            && !ops.iter().any(|o| under(&o.from_path, &free) || under(&o.to_path, &free))
        {
            return Ok(free);
        }
    }
    anyhow::bail!("no free name beside '{path}'")
}

/// What to do with the journaled delete `op` of a file.
#[derive(PartialEq, Eq)]
pub(super) enum Delete {
    Send,
    /// Not sent; its file has a row again.
    Spared,
    Unknown,
}

/// The last check before a journaled DELETE. Its file, found again online-only,
/// gets its row back with what the server has for it: at the path the server
/// has it, or, when that row is another file's by now, under a free name the
/// server moves it to first. From there it follows its file like any other.
pub(super) fn spare_replaced(db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, op: &MoveOp) -> Result<Delete> {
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
