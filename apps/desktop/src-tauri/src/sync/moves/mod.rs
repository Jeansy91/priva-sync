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

mod apply;
mod content;
mod detect;
mod folders;
mod journal;
mod placeholders;
mod server;
#[cfg(test)]
mod tests;

pub(super) use apply::{
    apply_move,
    claim,
    holds_another_rows_file,
    moved_on,
    prepare_upload_batch,
    settle_occupant,
    takes_another_file,
};
#[cfg(test)]
pub(super) use apply::move_row;
pub(super) use content::{
    has_local_change,
    has_stale_identity,
    is_other_file,
    look,
    mark_all,
    mark_in_place,
    mark_synced,
    may_mark_in_sync,
    Read,
    read_unheld,
    settle_shared_identities,
    still_there,
    take_identity,
};
#[cfg(test)]
pub(super) use content::repoint_synced;
pub(super) use detect::{adopt, may_delete, resolve_vacated};
pub(super) use folders::{delete_folder, delete_outermost_first, FolderDelete, FOLDER_DELETES};
pub(super) use journal::{
    arrived_at,
    forget_deleted,
    has_remote_work,
    held_paths,
    in_flight,
    InFlight,
    is_held,
    now_held,
    own_upload,
    record_upload,
    Recorded,
    upload_refused,
    upload_starts,
};
#[cfg(windows)]
pub(crate) use placeholders::claim_online_only_files;
#[cfg_attr(not(windows), allow(unused_imports))]
pub(crate) use placeholders::{free_up, hydration_target};
#[cfg(test)]
pub(super) use placeholders::{claim_online_only, free_up_with};
#[cfg_attr(not(windows), allow(unused_imports))]
pub(crate) use server::heal_version;
pub(super) use server::{execute_moves, heal_moved_versions, retarget_finished};

use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::db::{LocalDb, LocalFile, SyncRootEntry, SyncStatus};

use super::ignore::IgnoreMatcher;
use super::local_fs::LocalFs;
use super::paths::{is_behind_link, resolve_row_path};

// The submodules name the sync module's items as `super::…`, as the code did
// while it was one file.
use super::{hash_file, local_fs, predicates, Progress, RETRY_STAT_BATCH_SIZE};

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

/// Where to reach the entry of the row `rel`. An error when a link is in the
/// way: nothing is changed through one. For a mere look use [`row_stands`], so
/// that one link does not stop a whole pass (ADR-0105).
fn row_abs(db: &LocalDb, root: &SyncRootEntry, rel: &str) -> Result<PathBuf> {
    Ok(resolve_row_path(db, &root.id, Path::new(&root.local_path), rel)?)
}

/// [`row_abs`], `None` behind a link: nothing of the sync folder stands there.
fn row_stands(db: &LocalDb, root: &SyncRootEntry, rel: &str) -> Result<Option<PathBuf>> {
    match resolve_row_path(db, &root.id, Path::new(&root.local_path), rel) {
        Ok(path) => Ok(Some(path)),
        Err(e) if is_behind_link(&e) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Whether an entry of the sync folder is at the path of the row `rel`.
fn row_exists(db: &LocalDb, root: &SyncRootEntry, rel: &str) -> Result<bool> {
    Ok(match row_stands(db, root, rel)? {
        Some(path) => path.try_exists()?,
        None => false,
    })
}

/// The identity of the entry of the sync folder at the path of the row `rel`.
fn row_identity(db: &LocalDb, fs: &dyn LocalFs, root: &SyncRootEntry, rel: &str) -> Result<Option<Vec<u8>>> {
    Ok(row_stands(db, root, rel)?.and_then(|path| fs.identity(&path).ok()))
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

fn parent_and_name(rel: &str) -> (&str, &str) {
    rel.rsplit_once('/').unwrap_or(("", rel))
}

fn never_sent(row: &LocalFile) -> bool {
    !row.is_dir && row.server_version < 0 && row.server_hash.is_none()
}

/// Run blocking filesystem work off the async workers. The hydration callback
/// runs on the same runtime, so a worker stuck in a Cloud Files call can starve
/// the very download that call is waiting for.
pub(super) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(work).await?
}
