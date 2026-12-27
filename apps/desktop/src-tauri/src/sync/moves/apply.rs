//! Letting the rows follow a move that is known.

use std::path::Path;

use anyhow::Result;
use tracing::{info, warn};
use unicode_normalization::UnicodeNormalization as _;

use crate::db::{LocalDb, LocalFile, SyncRootEntry, SyncStatus};

use super::{
    excluded, in_other_root, in_recycle_bin, is_other_rows_file, never_sent, parent_and_name, PARKED, row_abs, row_exists, row_identity, row_stands, server_has, server_known, under,
};
use super::content::{lives_elsewhere, repoint, still_there, take_identity, untouched};
use super::journal::follow;
use super::super::local_fs::{find, LocalFs, Location};
use super::super::paths::{relative_path, row_key};

/// Whether the file of the row at `from`, found at `to`, moved along with its
/// folder although something new stands at its old path: a folder renamed and
/// its old name taken again. An editor keeping a backup beside the file it
/// saves looks the same otherwise, so only on evidence: the same name in
/// another folder, which by its identity is the very folder of the old path, or
/// one the server has nothing in yet.
pub(super) fn moved_with_folder(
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
pub(super) fn lift(db: &LocalDb, root: &SyncRootEntry, from: &str, to: &str) -> Result<(String, String)> {
    let (mut from, mut to) = (from.to_string(), to.to_string());
    loop {
        let ((from_dir, from_name), (to_dir, to_name)) = (parent_and_name(&from), parent_and_name(&to));
        if from_name != to_name
            || from_dir.is_empty()
            || to_dir.is_empty()
            || under(from_dir, to_dir)
            || under(to_dir, from_dir)
            || row_exists(db, root, from_dir)?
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
    if row_identity(db, fs, root, to)?.is_some_and(|current| current == own) {
        return Ok(true);
    }
    let base = Path::new(&root.local_path);
    Ok(!matches!(find(fs, base, &own), Location::At(found)
        if relative_path(base, &found).is_ok() && !in_recycle_bin(&found)))
}

/// Let the rows follow a move from `from` to `to` and note what the server is
/// owed. The destination must not hold rows the server knows.
pub(in crate::sync) fn apply_move(db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, from: &str, to: &str) -> Result<bool> {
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
    // A link there by now: the row has followed, the rest is judged later.
    let Some(abs) = row_stands(db, root, to)? else { return Ok(true) };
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

/// The entry at `rel` has a row, but its placeholder stores the path of another
/// one whose file is gone from there: an online-only file renamed onto this
/// path. Give that row the file's identity, so it is found here — a row written
/// by an older version has none of its own.
pub(in crate::sync) fn claim(
    db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, path: &Path, rel: &str,
) -> Result<()> {
    let _gate = db.gate();
    let Some(blob) = fs.placeholder_path(path).filter(|b| b != rel) else { return Ok(()) };
    let Some(source) = db.get_file(&root.id, &blob)? else { return Ok(()) };
    // Behind a link: nothing stands there any more.
    let old = row_stands(db, root, &source.path)?;
    // Not one that only took over the name since, nor when the file is already
    // the file of the row it stands at.
    let accounted = db.get_file(&root.id, rel)?
        .is_some_and(|r| r.file_identity.is_some() && r.file_identity == fs.identity(path).ok());
    // The row may have taken the identity of a new, plain file put at its path
    // unheard, whose upload is still owed. The online file naming that path is
    // the row's own then, and the upload would go over its only content.
    let replaced = source.sync_status == SyncStatus::Pending
        && fs.is_dehydrated(path)
        && old.as_deref().is_some_and(|old| old.is_file() && fs.placeholder_path(old).is_none());
    if source.is_dir
        || !server_known(&source)
        || accounted
        || (row_exists(db, root, &source.path)? && fs.placeholder_path(old.as_deref().unwrap_or(path)).as_ref() == Some(&blob))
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
    Ok(row.file_identity.is_some() && row_identity(db, fs, root, &row.path)? == row.file_identity)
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
pub(in crate::sync) fn settle_occupant(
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
pub(in crate::sync) fn holds_another_rows_file(
    db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, path: &Path, rel: &str,
) -> Result<bool> {
    let identity = fs.identity(path).ok();
    let is_dir = path.is_dir();
    if let Some(id) = &identity {
        for other in db.list_rows_by_identity(&root.id, id)? {
            if other.path != rel
                && other.is_dir == is_dir
                && server_known(&other)
                && row_identity(db, fs, root, &other.path)? != identity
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
        let old = row_stands(db, root, &other.path)?;
        if !row_exists(db, root, &other.path)? || old.and_then(|old| fs.placeholder_path(&old)).as_ref() != Some(&blob) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether nothing is at `path` because the file of the row at `rel` has moved
/// on inside the folder, reported or not. A folder the server has and no row
/// here yet: whether that is so for any file below it.
pub(in crate::sync) fn moved_on(db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, path: &Path, rel: &str) -> Result<bool> {
    if !fs.can_locate() || path.try_exists()? {
        return Ok(false);
    }
    let base = Path::new(&root.local_path);
    let elsewhere = |row: &LocalFile| row.file_identity.as_deref().is_some_and(|own| {
        matches!(find(fs, base, own), Location::At(found)
            if relative_path(base, &found).is_ok() && !in_recycle_bin(&found))
    });
    Ok(match db.get_file(&root.id, rel)? {
        Some(row) => elsewhere(&row),
        None => db.list_rows_under(&root.id, rel)?.iter().any(|r| !r.is_dir && elsewhere(r)),
    })
}

/// Whether applying a rename from the server, of the row at `old` (at `old_abs`)
/// to `new_abs`, would hand that row's identity to a file that is not its own:
/// one already standing at the target, or one that has taken the old path.
pub(in crate::sync) fn takes_another_file(
    db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, old: &str, old_abs: &Path, new_abs: &Path,
) -> Result<bool> {
    let Some(row) = db.get_file(&root.id, old)?.filter(|r| !r.is_dir) else { return Ok(false) };
    let Some(own) = row.file_identity.as_deref() else { return Ok(false) };
    Ok(fs.identity(new_abs).is_ok_and(|current| current != own) || lives_elsewhere(fs, root, &row, old_abs))
}

/// Make room at `to` and move `from` there. `false` when that has to wait.
pub(in crate::sync) fn move_row(db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, row: &LocalFile, to: &str) -> Result<bool> {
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
        && !row_exists(db, root, &row.path)?;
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
        let target_abs = row_stands(db, root, &target)?;
        // The name alone says nothing: what stands there may be another file
        // while this one is somewhere else.
        if !row_exists(db, root, &target)?
            || (!row.is_dir && target_abs.is_some_and(|at| lives_elsewhere(fs, root, &row, &at)))
        {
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
        let Some(identity) = row_identity(db, fs, root, from)? else { return Ok(false) };
        db.set_file_identity(&root.id, from, &identity)?;
        db.set_status(&root.id, from, SyncStatus::Synced)?;
        return Ok(true);
    }
    db.record_folder_removal(&root.id, from)?;
    Ok(true)
}

/// A staged file the server never had which is, by identity, the file of a row
/// missing from its path, such as one parked during a swap: it was not created,
/// that row moved here. `true` when the row took over.
fn join_staged(db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, staged: &LocalFile) -> Result<bool> {
    if !never_sent(staged) || !db.get_file(&root.id, &staged.path)?.as_ref().is_some_and(never_sent) {
        return Ok(false);
    }
    let Some(identity) = row_identity(db, fs, root, &staged.path)? else { return Ok(false) };
    for old in db.list_rows_by_identity(&root.id, &identity)? {
        if old.path != staged.path
            && !old.is_dir
            && server_known(&old)
            && !row_exists(db, root, &old.path)?
        {
            return apply_move(db, fs, root, &old.path, &staged.path);
        }
    }
    Ok(false)
}

/// Last look at an upload batch: drop what turns out to be a move, and every
/// upload that would go over a row whose file is elsewhere.
pub(in crate::sync) fn prepare_upload_batch(db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, batch: &mut Vec<LocalFile>) {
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
pub(super) fn content_arrived(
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
    let Some(abs) = row_stands(db, root, to)? else { return Ok(false) };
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
pub(super) fn retire_arrived(db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, row: &LocalFile, to: &str) -> Result<()> {
    db.set_status(&root.id, &row.path, SyncStatus::PendingDelete)?;
    if let Some(own) = row.file_identity.as_deref() {
        if row_stands(db, root, to)?.is_some_and(|at| still_there(fs, &at, own)) {
            db.set_file_identity(&root.id, to, own)?;
        }
    }
    Ok(())
}
