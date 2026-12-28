//! Online-only files: claiming them, freeing space and hydration.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::sync::Arc;

use anyhow::Result;
use tracing::warn;

use crate::db::{LocalDb, LocalFile, MoveOp, SyncRootEntry, SyncStatus};

#[cfg(windows)]
use super::blocking;
use super::server_known;
#[cfg(any(windows, test))]
use super::{in_recycle_bin, row_stands};
use super::content::{Read, read_to_compare, repoint_synced, server_has_bytes, stage_unnoticed_edit};
#[cfg(any(windows, test))]
use super::content::{lives_elsewhere, untouched};
use super::journal::{below, comparable, follow, held_paths, is_held, unfollow};
use super::super::local_fs::{Held, LocalFs};
use super::super::paths::row_key;

/// Before anything is noticed, uploaded or fetched: rows of an older version
/// without an identity take it from their online-only file, wherever in the
/// folder that stands by now. Its placeholder cannot have been rewritten, so
/// the path it stores tells the row; once a later step has written another file
/// over that row, nothing tells the two apart any more (ADR-0101).
#[cfg(any(windows, test))]
pub(in crate::sync) fn claim_online_only(db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry) -> Result<()> {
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
                let Some(abs) = row_stands(db, root, &one.0)? else { continue };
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
pub(in crate::sync) fn free_up_with(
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
