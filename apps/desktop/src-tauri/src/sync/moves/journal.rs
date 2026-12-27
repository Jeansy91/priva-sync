//! The journal of owed moves: following paths through it, and what requests
//! in flight mean once their answer comes.

use std::collections::{BTreeSet, HashSet};

use anyhow::Result;
use tracing::{info, warn};
use unicode_normalization::UnicodeNormalization as _;

use crate::db::{LocalDb, LocalFile, MoveOp, SyncRootEntry, SyncStatus};

use super::{never_sent, row_abs, row_exists, row_stands, under};

// ─── Requests in flight ───────────────────────────────────────────────────────
//
// The watcher goes on recording while the server is asked: what was read before
// a request says nothing about where things stand when its answer comes. Every
// answer is applied under the gate, to the journal and rows as they are then.

/// What a request about a path started from.
pub(in crate::sync) struct InFlight {
    ops:      HashSet<i64>,
    identity: Option<Vec<u8>>,
    /// Where rows carried the identity already.
    rows:     Vec<String>,
    /// Size and mtime the row had staged.
    staged:   Option<(i64, i64)>,
    /// The server had nothing at the path, as far as this client knows.
    unknown:  bool,
}

pub(in crate::sync) fn in_flight(db: &LocalDb, root_id: &str, path: &str, identity: Option<Vec<u8>>) -> InFlight {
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
pub(in crate::sync) fn arrived_at(db: &LocalDb, root_id: &str, path: &str, sent: &InFlight) -> Result<Option<String>> {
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
pub(in crate::sync) struct Recorded {
    pub path:  String,
    /// Nothing happened to it meanwhile: the row is in sync.
    pub clean: bool,
}

/// Enter what the server answered to the upload of `path`. The server has the
/// bytes there from now on, whatever has happened locally: the row standing for
/// that path learns it in any case. `None` when there is no such row.
pub(in crate::sync) fn record_upload(
    db: &LocalDb, root_id: &str, path: &str, sent: &InFlight, hash: &[u8], version: i64,
) -> Result<Option<Recorded>> {
    let _gate = db.gate();
    let newer = sent.newer(db, root_id)?;
    // Folders are sent with no content.
    if !hash.is_empty() {
        db.drop_unclaimed(root_id, path, hash)?;
    }
    // Deleted while it was on its way: the delete means what has just arrived.
    let mut deleted = false;
    for (i, op) in newer.iter().enumerate() {
        if op.is_delete && !op.is_dir && unfollow(&newer[..i], &op.from_path) == path {
            db.set_move_version(op.id, version)?;
            deleted = true;
        }
    }
    // What arrived and no row or journal entry stands for is the server's
    // alone: to be removed there, or replaced by what has the name now.
    let unclaimed = || -> Result<Option<Recorded>> {
        if !deleted && !hash.is_empty() {
            db.note_unclaimed(root_id, path, hash, version)?;
        }
        Ok(None)
    };
    let Some(now) = stands_at(&newer, path) else { return unclaimed() };
    // A new file, renamed or deleted on its way there: no move or delete was
    // journaled for it, as the server did not have it then.
    if now == path && sent.unknown && !hash.is_empty() {
        if let Some(recorded) = left_behind(db, root_id, path, sent, hash, version)? {
            return Ok(recorded);
        }
    }
    let Some(row) = db.get_file(root_id, &now)? else { return unclaimed() };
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

/// The content `hash` is about to be sent to `path`. Until the server has
/// answered, it may have it there without anything here saying so.
pub(in crate::sync) fn upload_starts(db: &LocalDb, root_id: &str, path: &str, hash: &[u8]) {
    if let Err(e) = db.note_unclaimed(root_id, path, hash, -1) {
        warn!("cannot note the upload of '{path}': {e:#}");
    }
}

/// The server has certainly not taken it.
pub(in crate::sync) fn upload_refused(db: &LocalDb, root_id: &str, path: &str, hash: &[u8]) {
    if let Err(e) = db.drop_unclaimed(root_id, path, hash) {
        warn!("cannot drop the note on the upload of '{path}': {e:#}");
    }
}

/// An upload was refused over what the server has at `path`: whether that is
/// content this client sent itself. Then the row learns its version and the
/// next upload replaces it; there is no conflict with oneself.
pub(in crate::sync) fn own_upload(db: &LocalDb, root_id: &str, path: &str, server_hash: &str, version: i64) -> Result<bool> {
    let _gate = db.gate();
    let Some(sent) = db.list_unclaimed(root_id)?.into_iter()
        .find(|u| u.path == path && hex::encode(&u.hash) == server_hash)
    else { return Ok(false) };
    if db.get_file(root_id, path)?.is_none() {
        return Ok(false);
    }
    db.set_server_state(root_id, path, &sent.hash, version)?;
    db.drop_unclaimed(root_id, path, &sent.hash)?;
    Ok(true)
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
    if row_exists(db, &root, path)? || row.as_ref().is_some_and(|r| !own && !never_sent(r)) {
        return Ok(None);
    }
    let mut found = Vec::new();
    for other in db.list_rows_by_identity(root_id, identity)? {
        let Some(abs) = row_stands(db, &root, &other.path)? else { continue };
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
pub(in crate::sync) fn forget_deleted(db: &LocalDb, root: &SyncRootEntry, path: &str, sent: &InFlight) -> Result<()> {
    let _gate = db.gate();
    if sent.newer(db, &root.id)?.iter().any(|o| !o.is_delete && under(path, &o.to_path)) {
        return Ok(());
    }
    // A folder's delete takes what is below it along on the server: whatever
    // turned up there while it was asked for has to be sent again.
    for row in db.list_rows_under(&root.id, path)? {
        if row_exists(db, root, &row.path)? {
            db.reset_to_new(&root.id, &row.path)?;
        }
    }
    // A file there again: what the row knows of the server's copy is void.
    if row_exists(db, root, path)? {
        db.reset_to_new(&root.id, path)
    } else {
        db.delete_file_record(&root.id, path)
    }
}

/// Where `path` is after the moves in `ops`.
pub(super) fn follow(ops: &[MoveOp], path: &str) -> String {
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
pub(super) fn fate(later: &[MoveOp], path: &str) -> std::result::Result<String, i64> {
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
pub(super) fn comparable(path: &str) -> String {
    let path: String = path.replace('\\', "/").nfc().collect::<String>().to_lowercase();
    match path.split_once(':') {
        Some((drive, rest)) if drive.len() == 1 => rest.to_string(),
        _ => path,
    }
}

/// The server path of `on_disk`, spelled as given, if it is below `root`.
pub(super) fn below(root: &str, on_disk: &str) -> Option<String> {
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
pub(super) fn unfollow(ops: &[MoveOp], path: &str) -> String {
    let mut current = path.to_string();
    for op in ops.iter().rev().filter(|o| !o.is_delete) {
        if under(&current, &op.to_path) {
            current = format!("{}{}", op.from_path, &current[op.to_path.len()..]);
        }
    }
    current
}

/// Paths whose uploads and deletes must wait for the journal.
pub(in crate::sync) fn held_paths(db: &LocalDb, root_id: &str) -> Result<Vec<String>> {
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

pub(in crate::sync) fn is_held(held: &[String], path: &str) -> bool {
    held.iter().any(|h| under(path, h))
}

/// Whether a move noticed since a batch was picked holds `path` back: the
/// server has yet to hear of it, and would carry what is sent there now along.
pub(in crate::sync) fn now_held(db: &LocalDb, root_id: &str, path: &str) -> bool {
    held_paths(db, root_id).map_or(true, |held| is_held(&held, path))
}

/// Whether the server still has to hear of a move. Pulling before that would
/// apply server state to rows that already stand at their new paths.
pub(in crate::sync) fn has_remote_work(db: &LocalDb, root_id: &str) -> bool {
    db.list_moves(root_id).map_or(true, |ops| ops.iter().any(|o| !o.remote_done))
        // A pull would bring back what an overtaken upload left there.
        || db.list_unclaimed(root_id).map_or(true, |u| u.iter().any(|u| u.version >= 0))
}

/// The journal after `op`, as it is now.
pub(super) fn later_than(db: &LocalDb, root_id: &str, op: &MoveOp) -> Result<Vec<MoveOp>> {
    Ok(db.list_moves(root_id)?.into_iter().filter(|o| o.id > op.id).collect())
}

/// Where the entry `op` moves is by now (empty: replaced or deleted since), and
/// its row there.
pub(super) fn moved_entry(db: &LocalDb, root_id: &str, op: &MoveOp) -> Result<(String, std::result::Result<Option<LocalFile>, i64>)> {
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
pub(super) fn moved_on_server(db: &LocalDb, root_id: &str, op: &MoveOp) -> Result<()> {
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

pub(super) fn overlaps(a: &str, b: &str) -> bool {
    under(a, b) || under(b, a)
}

/// `path` with its leading `from` replaced by `to`, when it is under `from`.
pub(super) fn rebased(path: &str, from: &str, to: &str) -> Option<String> {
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

/// Finished entries owe nothing and are not part of the chain.
fn owed_after(db: &LocalDb, root_id: &str, op: &MoveOp) -> Result<Vec<MoveOp>> {
    Ok(later_than(db, root_id, op)?.into_iter().filter(|o| !o.remote_done).collect())
}

/// The pull may already be past their entry: fetch it again.
fn fetch_theirs(db: &LocalDb, root_id: &str, op: &MoveOp) -> Result<()> {
    db.record_failed_server_change(root_id, &op.to_path, "destination of a local move", 0)
}

pub(super) fn fold_away(db: &LocalDb, root: &SyncRootEntry, op: &MoveOp) -> Result<bool> {
    let _gate = db.gate();
    let Some((changed, removed)) = fold(op, &owed_after(db, &root.id, op)?) else { return Ok(false) };
    db.rewrite_moves(&root.id, &changed, &removed, None)?;
    fetch_theirs(db, &root.id, op)?;
    Ok(true)
}

/// Give the entry of `op` the name `free`, if nothing local stands in the way.
pub(super) fn take_name(db: &LocalDb, root: &SyncRootEntry, op: &MoveOp, free: &str) -> Result<bool> {
    let _gate = db.gate();
    let later = owed_after(db, &root.id, op)?;
    if later.iter().any(|k| under(&k.from_path, free) || under(&k.to_path, free) && !k.is_delete) {
        return Ok(false);
    }
    let (changed, local) = redirect(op, &later, free);
    let local = local.filter(|(old, new)| old != new);
    if let Some((_, new)) = &local {
        if row_stands(db, root, new)?.is_none() || row_exists(db, root, new)? || db.get_file(&root.id, new)?.is_some() {
            return Ok(false);
        }
    }
    warn!("'{}' is taken on the server — keeping ours as '{free}'", op.to_path);
    if let Some((old, new)) = &local {
        let (old, new) = (row_stands(db, root, old)?, row_abs(db, root, new)?);
        // Deleted locally in the meantime, or another file has been put there
        // and not been reported yet: only the journal and rows move.
        let own = db.get_file(&root.id, local.as_ref().map_or("", |(old, _)| old.as_str()))?
            .and_then(|r| r.file_identity)
            .is_none_or(|id| old.as_ref().is_some_and(|old| crate::identity::read(old).is_ok_and(|at| at == id)));
        if let Some(old) = old.filter(|_| own) {
            if old.try_exists()? {
                std::fs::rename(&old, &new)?;
            }
        }
    }
    db.rewrite_moves(&root.id, &changed, &[], local.as_ref().map(|(o, n)| (o.as_str(), n.as_str())))?;
    fetch_theirs(db, &root.id, op)?;
    Ok(true)
}
