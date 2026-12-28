//! Links inside a sync folder are neither followed nor synced (ADR-0105).

use std::path::PathBuf;

use crate::api::ServerFileEntry;
use crate::db::{LocalDb, SyncRootEntry, SyncStatus};
use crate::test_support::{sync_root, temp_dir};

use super::events::{stage_delete, stage_upload};
use super::local_fs::NoLocate;
use super::paths::{resolve_local_path, skip_linked_rel};
use super::walk::reconcile_local_inner;
use super::{adopt_server_files, apply_server_dir_entry, ServerRemoves};

struct Setup {
    _tmp: tempfile::TempDir,
    db: LocalDb,
    root: SyncRootEntry,
    base: PathBuf,
    outside: PathBuf,
}

/// A sync folder with `link`, a link to a folder outside holding `a.txt`.
fn setup() -> Setup {
    let tmp = temp_dir();
    let db = LocalDb::open(tmp.path().join("db.sqlite")).unwrap();
    let base = tmp.path().join("root");
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(&base).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("a.txt"), b"private").unwrap();
    std::os::unix::fs::symlink(&outside, base.join("link")).unwrap();
    let root = sync_root("r1", &base);
    Setup { _tmp: tmp, db, root, base, outside }
}

/// The row an earlier version left behind after uploading through the link.
fn synced(db: &LocalDb, path: &str) {
    db.upsert_file("r1", path, 7, 1, b"h", SyncStatus::Synced, Some(b"h")).unwrap();
}

fn rows(db: &LocalDb) -> Vec<(String, SyncStatus)> {
    db.list_rows_under("r1", "").unwrap().into_iter().map(|r| (r.path, r.sync_status)).collect()
}

#[test]
fn the_walk_neither_uploads_through_a_link_nor_deletes_what_went_up_before() {
    let s = setup();
    std::os::unix::fs::symlink(s.outside.join("a.txt"), s.base.join("file-link")).unwrap();
    synced(&s.db, "/link/a.txt");
    synced(&s.db, "/link/gone.txt");
    synced(&s.db, "/file-link");
    // A link standing where a real folder's row was.
    s.db.upsert_dir("r1", "/link", SyncStatus::Synced).unwrap();

    reconcile_local_inner(&s.db, &s.root).unwrap();

    assert_eq!(rows(&s.db), vec![], "nothing staged, the old rows forgotten");
}

#[test]
fn watcher_events_behind_a_link_stage_nothing() {
    let s = setup();
    let removes = ServerRemoves::default();

    assert_eq!(stage_upload(&s.db, &s.root, &s.base.join("link/a.txt")).unwrap(), None);
    assert_eq!(stage_upload(&s.db, &s.root, &s.base.join("link")).unwrap(), None);
    synced(&s.db, "/link/a.txt");
    std::fs::remove_file(s.outside.join("a.txt")).unwrap();
    let deleted = stage_delete(&s.db, &NoLocate, &removes, &s.root, &s.base.join("link/a.txt")).unwrap();

    assert_eq!(deleted, None);
    assert_eq!(rows(&s.db), vec![]);
    // Removing the link itself deletes nothing on the server either.
    std::fs::remove_file(s.base.join("link")).unwrap();
    let removed = stage_delete(&s.db, &NoLocate, &removes, &s.root, &s.base.join("link")).unwrap();
    assert_eq!(removed, None);
    assert_eq!(rows(&s.db), vec![]);
}

#[test]
fn nothing_the_server_asks_for_goes_through_a_link() {
    let s = setup();
    let mut entry = ServerFileEntry {
        id: "1".into(), path: "/link/new".into(), size: 0, mtime: String::new(),
        content_hash: None, is_deleted: false, updated_at: String::new(),
        server_version: Some(1), is_dir: true, seq: 1,
    };

    assert!(apply_server_dir_entry(&s.db, &s.root, &entry).is_err());
    assert!(!s.outside.join("new").exists());
    assert!(resolve_local_path(&s.base, "/link/a.txt").is_err());
    assert!(skip_linked_rel(&s.db, &NoLocate, "r1", &s.base, "/link/a.txt").unwrap());

    entry.path = "/link/a.txt".into();
    entry.is_dir = false;
    entry.content_hash = Some(blake3::hash(b"private").to_hex().to_string());
    assert_eq!(adopt_server_files(&s.db, &s.root, &[entry]).unwrap(), 0);
}

#[test]
fn one_entry_behind_a_link_does_not_stop_the_others() {
    let s = setup();
    synced(&s.db, "/link/caf\u{e9}");
    std::fs::write(s.base.join("z.txt"), b"same").unwrap();
    let entry = |path: &str| ServerFileEntry {
        id: path.into(), path: path.into(), size: 4, mtime: String::new(),
        content_hash: Some(blake3::hash(b"same").to_hex().to_string()), is_deleted: false,
        updated_at: String::new(), server_version: Some(2), is_dir: false, seq: 1,
    };

    // Spelled in NFD by the server, with a row in NFC behind the link.
    let entries = [entry("/link/cafe\u{301}"), entry("/z.txt")];

    assert_eq!(adopt_server_files(&s.db, &s.root, &entries).unwrap(), 1);
}

#[test]
fn a_sync_root_that_is_a_link_still_syncs() {
    let s = setup();
    let root = sync_root("r1", s.base.join("link"));

    reconcile_local_inner(&s.db, &root).unwrap();

    assert_eq!(rows(&s.db), vec![("/a.txt".to_string(), SyncStatus::Pending)]);
}
