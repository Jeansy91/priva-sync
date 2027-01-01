//! Deleting folders on the server.

use std::collections::HashSet;

use anyhow::{bail, Result};
use futures_util::future::try_join_all;
use futures_util::stream::{FuturesUnordered, StreamExt as _};
use tokio::sync::Semaphore;
use tracing::info;

use crate::api::{AuthedApi, DirEntry as ServerEntry};
use crate::db::{LocalDb, LocalFile, SyncRootEntry, SyncStatus};

use super::{excluded, parent_and_name, row_exists, row_stands, under};
use super::journal::{forget_deleted, in_flight};
use super::server::{live, MAX_LISTED_ENTRIES};

/// Everything the server lists directly in `folder`. A listing that is not one
/// is an error: what it leaves out would be taken along with the folder.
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
        // Strictly below, so that the walk down cannot go in circles.
        if let Some(stray) = page.entries.iter().find(|e| e.path == folder || !under(&e.path, folder)) {
            bail!("the server lists '{}' in '{folder}'", stray.path);
        }
        entries.extend(page.entries);
        if page.next_cursor.is_empty() {
            return Ok(entries);
        }
        if page.next_cursor == cursor || entries.len() > MAX_LISTED_ENTRIES {
            bail!("the server does not end its listing of '{folder}'");
        }
        cursor = page.next_cursor;
    }
}

/// How many folder deletes, and requests of theirs, are on the way at once. Few:
/// the server takes the deletes of one sync folder one after the other.
pub(in crate::sync) const FOLDER_DELETES: usize = 3;

/// Run `delete` for each of `folders`, those outside of each other side by
/// side. A folder waits for the one it is in, whose delete answers it.
pub(in crate::sync) async fn delete_outermost_first<F, Fut>(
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
pub(in crate::sync) enum FolderDelete {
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
pub(in crate::sync) async fn delete_folder(
    db: &LocalDb, api: &AuthedApi, root: &SyncRootEntry, row: &LocalFile, slots: &Semaphore,
) -> Result<FolderDelete> {
    let dir = row.path.as_str();
    let sent = {
        let _gate = db.gate();
        // Behind a link by now: nothing is sent (ADR-0105).
        let Some(at) = row_stands(db, root, dir)? else { return Ok(FolderDelete::Waits) };
        if at.is_dir() {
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
                _ if below.is_dir => row_stands(db, root, &below.path)?.is_some_and(|at| at.is_dir()),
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
        if folders.len() + files.len() > MAX_LISTED_ENTRIES {
            bail!("the server lists too much below '{dir}'");
        }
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
            Some(r) if row_stands(db, root, &path)?.is_some() && !row_exists(db, root, &path)? => deleted_here.push(r),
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
            // Everything below that is gone here is answered with it, files
            // included: a row left over would take the feed's echo of this
            // delete for someone else's (ADR-0109). What the watcher has just
            // seen leaving is judged like any other disappearance.
            let mut answered = Vec::new();
            for below in db.list_rows_under(&root.id, dir)? {
                if below.sync_status != SyncStatus::Disappeared && !row_exists(db, root, &below.path)? {
                    answered.push(below.path);
                }
            }
            db.delete_file_records(&root.id, &answered)?;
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
