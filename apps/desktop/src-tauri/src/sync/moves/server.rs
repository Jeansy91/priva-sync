//! Carrying the journal to the server.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use tracing::{info, warn};
use unicode_normalization::UnicodeNormalization as _;

use crate::api::{AuthedApi, FileStatEntry, MoveOutcome};
use crate::db::{LocalDb, MoveOp, SyncRootEntry, SyncStatus, Unclaimed};

use super::{blocking, is_other_rows_file, parent_and_name, row_abs, row_stands, under};
use super::content::{is_other_file, mark_all, mark_in_place, may_mark_in_sync, warn_once};
use super::detect::{Delete, spare_replaced};
use super::journal::{
    fate, fold_away, follow, has_remote_work, later_than, moved_entry, moved_on_server, overlaps, rebased, take_name,
    unfollow,
};
use super::super::local_fs::LocalFs;
use super::super::paths::is_safe_server_path;

// ─── Carrying moves to the server ─────────────────────────────────────────────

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

/// After folder moves of our own have come back through the feed: bring rows
/// below them that still carry an older version up to date. All folders of a
/// page share the requests: one each takes minutes after many renames.
pub(in crate::sync) async fn heal_moved_versions(
    db: &LocalDb, api: &AuthedApi, root: &SyncRootEntry, dirs: &[&str],
) -> Result<()> {
    let mut paths = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for dir in dirs {
        for row in db.list_rows_under(&root.id, dir)? {
            if !row.is_dir && row.sync_status == SyncStatus::Synced && row.server_hash.is_some()
                && db.server_file_id(&root.id, &row.path)?.is_some()
                && seen.insert(row.path.clone())
            {
                paths.push(row.path);
            }
        }
    }
    // A failed request leaves the other blocks to be asked about.
    let mut outcome = Ok(());
    let mut progress = super::Progress::new();
    for (i, chunk) in paths.chunks(super::RETRY_STAT_BATCH_SIZE).enumerate() {
        if progress.due() {
            let done = i * super::RETRY_STAT_BATCH_SIZE;
            info!("'{}': checked the versions of {done}/{} moved file(s)", root.name, paths.len());
        }
        let stats = match stat(api, root, chunk).await {
            Ok(stats) => stats,
            Err(e) => {
                outcome = Err(e);
                continue;
            }
        };
        let _gate = db.gate();
        if has_remote_work(db, &root.id) {
            break;
        }
        for entry in &stats {
            adopt_version(db, &root.id, &entry.path, entry)?;
        }
    }
    outcome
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
    // With a link at either place nothing is renamed back.
    let (here, back) = (row_stands(db, root, &current)?, row_stands(db, root, &op.from_path)?);
    let free = !owed.iter().any(|o| overlaps(&o.from_path, &op.from_path) || overlaps(&o.to_path, &op.from_path))
        && !overlaps(&op.from_path, &current)
        && db.get_file(&root.id, &op.from_path)?.is_none()
        && back.as_ref().is_some_and(|b| !b.exists())
        && here.as_ref().is_some_and(|h| h.exists());
    if let (true, Some(here), Some(back)) = (free, here, back) {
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

/// How long an upload without an answer is looked for: a slow server may
/// still store it.
const UNANSWERED_SECS: i64 = 3600;

/// Deal with uploads that no row holds the result of. What the server has of
/// them is this client's own: a row at the name takes it over, so that its
/// upload replaces it; a journaled delete sends its version; else it is deleted
/// there. Anything changed by someone else since stays.
async fn settle_unclaimed(db: &Arc<LocalDb>, api: &AuthedApi, root: &SyncRootEntry) -> Result<()> {
    let entries = db.list_unclaimed(&root.id)?;
    if entries.is_empty() {
        return Ok(());
    }
    let paths: Vec<String> = entries.iter().map(|u| u.path.clone()).collect();
    let mut stats = Vec::new();
    for chunk in paths.chunks(500) {
        stats.extend(stat(api, root, chunk).await?);
    }
    let now = chrono::Utc::now().timestamp();
    for sent in entries {
        let ours = live(&stats, &sent.path).filter(|s| {
            !s.is_dir
                && s.content_hash == hex::encode(&sent.hash)
                && (sent.version < 0 || s.server_version == sent.version)
        });
        let Some(there) = ours else {
            if sent.version >= 0 || now - sent.created_at > UNANSWERED_SECS {
                db.drop_unclaimed(&root.id, &sent.path, &sent.hash)?;
            }
            continue;
        };
        if !claim_upload(db, root, &sent, there.server_version)? {
            info!("'{}' was overtaken while it was uploaded, removing it on the server", sent.path);
            let version = there.server_version;
            let path = &sent.path;
            // Refused: changed there since, and theirs stays.
            api.call(|snap| async move {
                snap.delete_file(&root.server_root_id, path, version, root.is_mount()).await
            })
            .await?;
            remove_unclaimed_folders(db, api, root, path).await?;
        }
        db.drop_unclaimed(&root.id, &sent.path, &sent.hash)?;
    }
    Ok(())
}

/// Let a row or a journal entry stand for what the server has of `sent`.
fn claim_upload(db: &LocalDb, root: &SyncRootEntry, sent: &Unclaimed, version: i64) -> Result<bool> {
    let _gate = db.gate();
    let owed: Vec<MoveOp> = db.list_moves(&root.id)?.into_iter().filter(|o| !o.remote_done).collect();
    let here = match fate(&owed, &sent.path) {
        Ok(here) => here,
        Err(_) => {
            let delete = owed.iter().enumerate()
                .find(|(i, o)| o.is_delete && !o.is_dir && follow(&owed[..*i], &sent.path) == o.from_path);
            let Some((_, delete)) = delete else { return Ok(false) };
            db.set_move_version(delete.id, version)?;
            return Ok(true);
        }
    };
    // Another entry moving onto the name: the row there is that one's.
    if unfollow(&owed, &here) != sent.path || db.get_file(&root.id, &here)?.is_none_or(|r| r.is_dir) {
        return Ok(false);
    }
    db.set_server_state(&root.id, &here, &sent.hash, version)?;
    Ok(true)
}

/// The folders the server made for an upload that has been removed again, where
/// nothing here is that folder: they would come back with the next pull, or
/// stand in the way of a folder moving to the name.
async fn remove_unclaimed_folders(
    db: &LocalDb, api: &AuthedApi, root: &SyncRootEntry, path: &str,
) -> Result<()> {
    let mut dir = parent_and_name(path).0;
    while !dir.is_empty() {
        let claimed = {
            let _gate = db.gate();
            let owed: Vec<MoveOp> = db.list_moves(&root.id)?.into_iter().filter(|o| !o.remote_done).collect();
            fate(&owed, dir).is_ok_and(|to| to != dir)
                || (unfollow(&owed, dir) == dir
                    && (db.get_file(&root.id, dir)?.is_some()
                        || row_stands(db, root, dir)?.is_some_and(|p| p.is_dir())))
        };
        if claimed || !server_folder_is_empty(api, root, dir).await? {
            break;
        }
        api.call(|snap| async move { snap.delete_file(&root.server_root_id, dir, -1, root.is_mount()).await })
            .await?;
        dir = parent_and_name(dir).0;
    }
    Ok(())
}

/// Send the owed operations in order, stopping at the first that has to be
/// retried, then re-point the placeholders of everything that moved.
pub(in crate::sync) async fn execute_moves(
    db: &Arc<LocalDb>, api: &AuthedApi, fs: &Arc<dyn LocalFs>, root: &SyncRootEntry,
) -> Result<()> {
    // Before any move: those would find these in their way.
    if let Err(e) = settle_unclaimed(db, api, root).await {
        warn!("cannot settle overtaken uploads, retrying later: {e:#}");
        return Ok(());
    }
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
pub(in crate::sync) fn retarget_finished(db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry) -> Result<()> {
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
            let Some(abs) = row_stands(db, root, &row.path)? else { continue };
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

pub(super) fn live<'a>(stats: &'a [FileStatEntry], path: &str) -> Option<&'a FileStatEntry> {
    stats.iter().find(|s| s.path == path && s.found && !s.is_deleted)
}

/// Whether the server has nothing but folders below `dir`.
async fn server_folder_is_empty(api: &AuthedApi, root: &SyncRootEntry, dir: &str) -> Result<bool> {
    // Whatever is wrong with the listing: not empty.
    let mut seen = HashSet::from([dir.to_string()]);
    let mut folders = vec![dir.to_string()];
    let mut listed = 0;
    while let Some(folder) = folders.pop() {
        let mut cursor = String::new();
        loop {
            let page = api
                .call(|snap| {
                    let (folder, cursor) = (&folder, &cursor);
                    async move { snap.list_dir(&root.server_root_id, folder, cursor, root.is_mount()).await }
                })
                .await?;
            listed += page.entries.len().max(1);
            if listed > MAX_LISTED_ENTRIES {
                return Ok(false);
            }
            for entry in page.entries {
                if !entry.is_dir || !listed_in(&folder, &entry.path) {
                    return Ok(false);
                }
                if seen.insert(entry.path.clone()) {
                    folders.push(entry.path);
                }
            }
            if page.next_cursor.is_empty() {
                break;
            }
            if page.next_cursor == cursor {
                return Ok(false);
            }
            cursor = page.next_cursor;
        }
    }
    Ok(true)
}

/// Bound on what one walk over server listings takes in, pages included:
/// far beyond any real folder, so that a server cannot keep it going for ever.
pub(super) const MAX_LISTED_ENTRIES: usize = 5_000_000;

/// Whether `path`, as listed for `folder`, names an entry directly in it that
/// is safe to use as a local path.
fn listed_in(folder: &str, path: &str) -> bool {
    path.strip_prefix(folder)
        .and_then(|rest| rest.strip_prefix('/'))
        .is_some_and(|name| !name.is_empty() && !name.contains('/'))
        && is_safe_server_path(path)
}

/// The files the server has below `dir`.
async fn server_files(api: &AuthedApi, root: &SyncRootEntry, dir: &str) -> Result<Vec<String>> {
    let mut seen = HashSet::from([dir.to_string()]);
    let mut folders = vec![dir.to_string()];
    let mut files = Vec::new();
    let mut listed = 0;
    while let Some(folder) = folders.pop() {
        let mut cursor = String::new();
        loop {
            let page = api
                .call(|snap| {
                    let (folder, cursor) = (&folder, &cursor);
                    async move { snap.list_dir(&root.server_root_id, folder, cursor, root.is_mount()).await }
                })
                .await?;
            listed += page.entries.len().max(1);
            // A partial list would pass for the whole folder.
            if listed > MAX_LISTED_ENTRIES {
                return Err(Refused(format!("the server lists too much below '{dir}'")).into());
            }
            for entry in page.entries {
                // Only what lies in it, and nothing twice.
                if !listed_in(&folder, &entry.path) || !seen.insert(entry.path.clone()) {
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
            if page.next_cursor == cursor {
                return Err(Refused(format!("the server repeats a page of '{folder}'")).into());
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
                    if row_abs(db, root, &here).is_ok_and(|p| p.is_file() && !crate::cloud_files::is_dehydrated(&p)) {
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

/// Something was moved out of a folder that is gone here and never had a row,
/// the pull being behind: nothing else would remove it on the server, and the
/// pull would make it here again, empty. Journal its removal, which spares a
/// folder with files.
fn remove_left_folder(db: &LocalDb, root: &SyncRootEntry, from: &str) -> Result<()> {
    let _gate = db.gate();
    // The outermost one that is gone takes those inside it along.
    for (end, _) in from.match_indices('/').skip(1) {
        let dir = &from[..end];
        // Behind a link, or not answering: it counts as standing (ADR-0105).
        if row_abs(db, root, dir).map_or(true, |p| p.try_exists().unwrap_or(true)) {
            continue;
        }
        let journaled = db.list_moves(&root.id)?.iter().any(|o| o.is_delete && o.is_dir && o.from_path == dir);
        if db.get_file(&root.id, dir)?.is_none() && !journaled {
            db.record_folder_removal(&root.id, dir)?;
        }
        break;
    }
    Ok(())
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
            moved_on_server(db, &root.id, op)?;
            remove_left_folder(db, root, &op.from_path)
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
        let Some(abs) = row_stands(db, root, &row.path)? else { continue };
        if !row.is_dir && !moving_in.contains(&row.path) && abs.is_file() && !crate::cloud_files::is_dehydrated(&abs) {
            db.reset_to_new(&root.id, &row.path)?;
        }
    }
    db.delete_move(op.id)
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

#[cfg(test)]
mod listing_tests {
    use super::*;

    #[tokio::test]
    async fn only_direct_safe_entries_of_a_listing_are_taken() {
        let mut server = mockito::Server::new_async().await;
        server.mock("GET", "/api/v1/sync-roots/srv-1/files")
            .match_query(mockito::Matcher::UrlEncoded("path".into(), "/d".into()))
            .with_header("content-type", "application/json")
            .with_body(serde_json::json!({ "entries": [
                { "path": "/d/a" },
                { "path": "/d/a" },
                { "path": "/elsewhere/b" },
                { "path": "/d/.." },
                { "path": "/d/x/y" },
                { "path": "/d\\c" },
            ]}).to_string())
            .create_async().await;
        let (api, _tmp) = crate::api::authed_for(server.url(), "token");
        let root = crate::test_support::sync_root("r1", "/unused");

        assert_eq!(server_files(&api, &root, "/d").await.unwrap(), vec!["/d/a".to_string()]);
    }

    #[tokio::test]
    async fn a_folder_whose_listing_leads_elsewhere_is_not_empty() {
        let mut server = mockito::Server::new_async().await;
        for (dir, entry) in [("/d", "/elsewhere"), ("/elsewhere", "/elsewhere")] {
            server.mock("GET", "/api/v1/sync-roots/srv-1/files")
                .match_query(mockito::Matcher::UrlEncoded("path".into(), dir.into()))
                .with_header("content-type", "application/json")
                .with_body(serde_json::json!({ "entries": [{ "path": entry, "is_dir": true }] }).to_string())
                .expect_at_most(1)
                .create_async().await;
        }
        let (api, _tmp) = crate::api::authed_for(server.url(), "token");
        let root = crate::test_support::sync_root("r1", "/unused");

        let empty = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            server_folder_is_empty(&api, &root, "/d"),
        ).await;
        assert!(!empty.expect("the walk ends").unwrap());
    }
}
