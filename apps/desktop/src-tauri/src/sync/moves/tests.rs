//! Renames and deletions end to end (ADR-0101): the watcher staging, the walk,
//! the resolve step and the journal against a mocked server, with [`FakeFs`]
//! standing in for what only Windows has.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use mockito::{Matcher, Mock, ServerGuard};

use crate::sync::predicates::{merge_prefix_moves, RenamePlan};
use crate::sync::reconcile::{earlier_in_page, mirror_server_rename, settle_move_echoes};
use crate::sync::events::{record_rename, RenameStep, stage_delete, stage_dir_created_with, stage_upload_with};
use crate::sync::local_fs::{FakeFs, LocalFs};
use crate::sync::moves;
use crate::sync::resolve_disappeared::resolve_disappeared_for_root;
use crate::sync::walk::reconcile_local_with;
use crate::sync::ServerRemoves;
use crate::api::AuthedApi;
use crate::db::{LocalDb, SyncRootEntry, SyncStatus};
use crate::test_support::{sync_root, temp_dir};

const FILES: &str = "/api/v1/sync-roots/srv-1/files";

struct World {
    tmp:     tempfile::TempDir,
    db:      Arc<LocalDb>,
    fs:      Arc<FakeFs>,
    root:    SyncRootEntry,
    api:     AuthedApi,
    server:  ServerGuard,
    removes: ServerRemoves,
    _api_db: tempfile::TempDir,
}

impl World {
    async fn new() -> Self {
        let tmp = temp_dir();
        std::fs::create_dir(tmp.path().join("root")).unwrap();
        // Outside `area` for the fake: the database must not be searched.
        let db = Arc::new(LocalDb::open(tmp.path().join("db.sqlite")).unwrap());
        let root = sync_root("root-1", tmp.path().join("root"));
        db.upsert_sync_root("root-1", "R", &root.local_path, "srv-1", "on_demand", false, "owned").unwrap();
        let server = mockito::Server::new_async().await;
        let (api, _api_db) = crate::api::authed_for(server.url(), "token");
        let fs = Arc::new(FakeFs::new(tmp.path()));
        Self { tmp, db, fs, root, api, server, removes: ServerRemoves::default(), _api_db }
    }

    /// A listing of the root with one file.
    async fn lists(&mut self, rel: &str, content: &str) -> mockito::Mock {
        let entry = serde_json::json!({"path": rel, "id": "other", "content_hash": blake3::hash(content.as_bytes()).to_hex().to_string()});
        self.server.mock("GET", FILES)
            .match_query(mockito::Matcher::Any)
            .with_header("content-type", "application/json")
            .with_body(serde_json::json!({"entries": [entry], "next_cursor": ""}).to_string())
            .create_async().await
    }

    /// An older server: a tombstone answers for `from`, nothing is at `to`.
    async fn tombstone_stat(&mut self, from: &str, to: &str) -> mockito::Mock {
        self.server.mock("POST", "/api/v1/sync-roots/srv-1/files/stat")
            .with_header("content-type", "application/json")
            .with_body(serde_json::json!({ "results": [
                {"path": from, "found": true, "is_deleted": true, "server_version": 1},
                {"path": to, "found": false},
            ]}).to_string())
            .create_async().await
    }

    fn abs(&self, rel: &str) -> PathBuf {
        Path::new(&self.root.local_path).join(rel.trim_start_matches('/'))
    }

    /// A file both sides have, as a placeholder. Without `identity` the row is
    /// one an older version wrote.
    fn file_with(&self, rel: &str, content: &str, dehydrated: bool, identity: bool) {
        let path = self.abs(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
        let hash = crate::sync::hash_file(&path).unwrap();
        let mtime = path.metadata().unwrap().modified().unwrap()
            .duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
        self.db.upsert_synced_with_version("root-1", rel, content.len() as i64, mtime, &hash, 3).unwrap();
        if identity {
            self.db.set_file_identity("root-1", rel, &self.fs.identity(&path).unwrap()).unwrap();
        }
        self.fs.placeholder(&path, rel, dehydrated);
        // As a placeholder of a synced row is.
        self.fs.note_marked(&self.fs.identity(&path).unwrap(), &path);
    }

    fn online(&self, rel: &str) {
        self.file_with(rel, &format!("content of {rel}"), true, true);
    }

    fn hydrated(&self, rel: &str) {
        self.file_with(rel, &format!("content of {rel}"), false, true);
    }

    fn folder(&self, rel: &str, identity: bool) {
        let path = self.abs(rel);
        std::fs::create_dir_all(&path).unwrap();
        self.db.upsert_dir("root-1", rel, SyncStatus::Synced).unwrap();
        if identity {
            self.db.set_file_identity("root-1", rel, &self.fs.identity(&path).unwrap()).unwrap();
        }
    }

    fn mv(&self, from: &str, to: &str) {
        std::fs::create_dir_all(self.abs(to).parent().unwrap()).unwrap();
        std::fs::rename(self.abs(from), self.abs(to)).unwrap();
    }

    /// The watcher's `From` / `Remove`.
    fn gone(&self, rel: &str) {
        stage_delete(&self.db, &*self.fs, &self.removes, &self.root, &self.abs(rel)).unwrap();
    }

    /// The watcher's `To` / `Create`.
    fn came(&self, rel: &str) {
        let path = self.abs(rel);
        if path.is_dir() {
            stage_dir_created_with(&self.db, &*self.fs, &self.root, &path).unwrap();
        } else {
            stage_upload_with(&self.db, &*self.fs, &self.root, &path).unwrap();
        }
    }

    fn walk(&self) {
        reconcile_local_with(&self.db, &*self.fs, &self.root).unwrap();
    }

    /// One sync cycle's resolve step and delete pass, as `process_uploads`
    /// runs them. Returns whether a walk was asked for.
    async fn cycle(&self) -> bool {
        let needs_walk = resolve_disappeared_for_root(&self.db, &(self.fs.clone() as Arc<dyn LocalFs>), &self.api, &self.root)
            .await
            .unwrap();
        let mut batch = self.db.list_pending_batch("root-1", 1000).unwrap();
        moves::prepare_upload_batch(&self.db, &*self.fs, &self.root, &mut batch);
        let held = moves::held_paths(&self.db, "root-1").unwrap();
        for row in batch {
            let vanished = row.sync_status == SyncStatus::PendingDelete || !self.abs(&row.path).exists();
            if vanished && !moves::is_held(&held, &row.path) && moves::may_delete(&self.db, &*self.fs, &self.root, &row) {
                let p = &row.path;
                self.api
                    .call(|snap| async move { snap.delete_file("srv-1", p, row.server_version, false).await })
                    .await
                    .unwrap();
                self.db.delete_file_record("root-1", &row.path).unwrap();
            }
        }
        needs_walk
    }

    async fn move_mock(&mut self, from: &str, to: &str, status: usize) -> Mock {
        self.server
            .mock("PATCH", FILES)
            .match_body(Matcher::Json(serde_json::json!({"op": "move", "from": from, "to": to})))
            .with_status(status)
            .expect(1)
            .create_async()
            .await
    }

    async fn no_delete(&mut self) -> Mock {
        self.server.mock("DELETE", FILES).match_query(Matcher::Any).expect(0).create_async().await
    }

    async fn delete_mock(&mut self, rel: &str) -> Mock {
        self.server
            .mock("DELETE", FILES)
            .match_query(Matcher::UrlEncoded("path".into(), rel.into()))
            .with_status(204)
            .expect(1)
            .create_async()
            .await
    }

    async fn stat_mock(&mut self, paths: &[&str], live: &[(&str, &str)]) -> Mock {
        let results: Vec<_> = paths
            .iter()
            .map(|p| match live.iter().find(|(l, _)| l == p) {
                Some((_, content)) => serde_json::json!({
                    "path": p, "found": true, "server_version": 9,
                    "content_hash": hex::encode(blake3::hash(content.as_bytes()).as_bytes()),
                }),
                None => serde_json::json!({"path": p, "found": false}),
            })
            .collect();
        self.server
            .mock("POST", "/api/v1/sync-roots/srv-1/files/stat")
            .match_body(Matcher::Json(serde_json::json!({ "paths": paths })))
            .with_header("content-type", "application/json")
            .with_body(serde_json::json!({ "results": results }).to_string())
            .create_async()
            .await
    }

    /// The row sits at `rel` as synced, and its placeholder names that path.
    fn assert_moved(&self, from: &str, rel: &str) {
        assert!(self.db.get_file("root-1", from).unwrap().is_none(), "row left at {from}");
        let row = self.db.get_file("root-1", rel).unwrap().unwrap_or_else(|| panic!("no row at {rel}"));
        assert_eq!(row.sync_status, SyncStatus::Synced, "{rel}");
        assert_eq!(row.server_version, 4, "the server raised the version of {rel}");
        assert_eq!(self.fs.placeholder_path(&self.abs(rel)).as_deref(), Some(rel));
        assert!(self.db.list_moves("root-1").unwrap().is_empty());
    }
}

// ── 1: renames become server moves ───────────────────────────────────────────

#[tokio::test]
async fn an_online_only_rename_with_from_and_to_is_a_server_move() {
    let mut w = World::new().await;
    w.online("/a.bin");
    let mv = w.move_mock("/a.bin", "/b.bin", 200).await;
    let no_delete = w.no_delete().await;

    w.mv("/a.bin", "/b.bin");
    w.gone("/a.bin");
    w.came("/b.bin");
    w.cycle().await;
    w.cycle().await;

    mv.assert_async().await;
    no_delete.assert_async().await;
    w.assert_moved("/a.bin", "/b.bin");
}

#[tokio::test]
async fn a_hydrated_rename_is_a_server_move_too() {
    let mut w = World::new().await;
    w.hydrated("/a.bin");
    let mv = w.move_mock("/a.bin", "/sub/b.bin", 200).await;
    let no_delete = w.no_delete().await;

    w.mv("/a.bin", "/sub/b.bin");
    w.gone("/a.bin");
    w.came("/sub/b.bin");
    w.cycle().await;
    w.cycle().await;

    mv.assert_async().await;
    no_delete.assert_async().await;
    let row = w.db.get_file("root-1", "/sub/b.bin").unwrap().unwrap();
    assert_eq!((row.sync_status, row.server_version), (SyncStatus::Synced, 4));
}

#[tokio::test]
async fn to_before_from_sends_the_same_move() {
    let mut w = World::new().await;
    w.online("/a.bin");
    let mv = w.move_mock("/a.bin", "/b.bin", 200).await;
    let no_delete = w.no_delete().await;

    w.mv("/a.bin", "/b.bin");
    w.came("/b.bin");
    w.gone("/a.bin");
    w.cycle().await;
    w.cycle().await;

    mv.assert_async().await;
    no_delete.assert_async().await;
    w.assert_moved("/a.bin", "/b.bin");
}

#[tokio::test]
async fn a_to_arriving_cycles_later_or_never_changes_nothing() {
    let mut w = World::new().await;
    w.online("/a.bin");
    let mv = w.move_mock("/a.bin", "/b.bin", 200).await;
    let no_delete = w.no_delete().await;

    w.mv("/a.bin", "/b.bin");
    w.gone("/a.bin");
    for _ in 0..3 {
        w.cycle().await;
    }
    w.came("/b.bin");
    w.cycle().await;

    mv.assert_async().await;
    no_delete.assert_async().await;
    w.assert_moved("/a.bin", "/b.bin");
}

#[tokio::test]
async fn a_rename_without_any_event_is_found_by_the_walk() {
    let mut w = World::new().await;
    w.online("/a.bin");
    let mv = w.move_mock("/a.bin", "/b.bin", 200).await;
    let no_delete = w.no_delete().await;

    w.mv("/a.bin", "/b.bin");
    w.walk();
    w.cycle().await;
    w.cycle().await;

    mv.assert_async().await;
    no_delete.assert_async().await;
    w.assert_moved("/a.bin", "/b.bin");
}

#[tokio::test]
async fn the_journal_survives_a_restart_and_a_failing_server() {
    let mut w = World::new().await;
    w.online("/a.bin");
    let failing = w.move_mock("/a.bin", "/b.bin", 503).await;
    let no_delete = w.no_delete().await;

    w.mv("/a.bin", "/b.bin");
    w.gone("/a.bin");
    w.cycle().await;
    failing.assert_async().await;
    assert!(moves::has_remote_work(&w.db, "root-1"), "the pull waits");
    assert_eq!(w.db.get_file("root-1", "/b.bin").unwrap().unwrap().sync_status, SyncStatus::Synced);
    failing.remove_async().await;

    // Restart: everything comes from the database file.
    w.db = Arc::new(LocalDb::open(w.tmp.path().join("db.sqlite")).unwrap());
    let mv = w.move_mock("/a.bin", "/b.bin", 200).await;
    w.cycle().await;
    w.cycle().await;

    mv.assert_async().await;
    no_delete.assert_async().await;
    w.assert_moved("/a.bin", "/b.bin");
}

#[tokio::test]
async fn while_a_move_is_outstanding_nothing_under_either_path_goes_out() {
    let mut w = World::new().await;
    w.online("/a.bin");
    let failing = w.server.mock("PATCH", FILES).with_status(503).create_async().await;
    let no_delete = w.no_delete().await;

    w.mv("/a.bin", "/b.bin");
    w.gone("/a.bin");
    w.cycle().await;
    // Deleted for real while the move is still owed.
    std::fs::remove_file(w.abs("/b.bin")).unwrap();
    w.gone("/b.bin");
    w.cycle().await;
    w.cycle().await;

    no_delete.assert_async().await;
    failing.remove_async().await;
    no_delete.remove_async().await;
    let mv = w.move_mock("/a.bin", "/b.bin", 200).await;
    let delete = w.delete_mock("/b.bin").await;
    w.cycle().await;
    w.cycle().await;
    mv.assert_async().await;
    delete.assert_async().await;
}

#[tokio::test]
async fn a_chain_of_renames_ends_at_the_last_name() {
    let mut w = World::new().await;
    w.online("/a.bin");
    let mv = w.move_mock("/a.bin", "/c.bin", 200).await;
    let no_delete = w.no_delete().await;

    w.mv("/a.bin", "/b.bin");
    w.mv("/b.bin", "/c.bin");
    for rel in ["/a.bin", "/b.bin"] {
        w.gone(rel);
    }
    w.came("/c.bin");
    w.cycle().await;
    w.cycle().await;

    mv.assert_async().await;
    no_delete.assert_async().await;
    w.assert_moved("/a.bin", "/c.bin");
}

#[tokio::test]
async fn a_chain_staged_step_by_step_replays_both_moves() {
    let mut w = World::new().await;
    w.online("/a.bin");
    let first = w.move_mock("/a.bin", "/b.bin", 200).await;
    let second = w.move_mock("/b.bin", "/c.bin", 200).await;
    let no_delete = w.no_delete().await;

    w.mv("/a.bin", "/b.bin");
    w.came("/b.bin");
    w.mv("/b.bin", "/c.bin");
    w.came("/c.bin");
    w.cycle().await;

    first.assert_async().await;
    second.assert_async().await;
    no_delete.assert_async().await;
    let row = w.db.get_file("root-1", "/c.bin").unwrap().unwrap();
    assert_eq!(row.server_version, 5);
    assert_eq!(w.fs.placeholder_path(&w.abs("/c.bin")).as_deref(), Some("/c.bin"));
}

#[tokio::test]
async fn swapped_names_keep_both_files() {
    let mut w = World::new().await;
    w.online("/a.bin");
    w.online("/b.bin");
    let parked = w.server
        .mock("PATCH", FILES)
        .match_body(Matcher::Regex("privasync-swap".into()))
        .with_status(200)
        .expect(2)
        .create_async()
        .await;
    let direct = w.server
        .mock("PATCH", FILES)
        .match_body(Matcher::Regex(r#""from":"/[ab].bin","op":"move","to":"/[ab].bin""#.into()))
        .with_status(200)
        .expect(1)
        .create_async()
        .await;
    let no_delete = w.no_delete().await;

    w.mv("/a.bin", "/tmp-name");
    w.mv("/b.bin", "/a.bin");
    w.mv("/tmp-name", "/b.bin");
    w.walk();
    w.gone("/a.bin");
    w.gone("/b.bin");
    for _ in 0..3 {
        w.cycle().await;
    }

    parked.assert_async().await;
    direct.assert_async().await;
    no_delete.assert_async().await;
    for (rel, was) in [("/a.bin", "/b.bin"), ("/b.bin", "/a.bin")] {
        let row = w.db.get_file("root-1", rel).unwrap().unwrap();
        assert_eq!(row.size, format!("content of {was}").len() as i64);
        assert_eq!(row.content_hash, blake3::hash(format!("content of {was}").as_bytes()).as_bytes());
        assert_eq!(w.fs.placeholder_path(&w.abs(rel)).as_deref(), Some(rel));
    }
    assert!(w.db.list_moves("root-1").unwrap().is_empty());
}

#[tokio::test]
async fn an_nfd_name_is_moved_under_its_nfc_path() {
    let mut w = World::new().await;
    w.online("/a.bin");
    let mv = w.move_mock("/a.bin", "/caf\u{00E9}.bin", 200).await;
    let no_delete = w.no_delete().await;

    w.mv("/a.bin", "/cafe\u{0301}.bin");
    w.gone("/a.bin");
    w.came("/cafe\u{0301}.bin");
    w.cycle().await;
    w.cycle().await;

    mv.assert_async().await;
    no_delete.assert_async().await;
    assert!(w.db.get_file("root-1", "/caf\u{00E9}.bin").unwrap().is_some());

    // And away from an NFD name again.
    let back = w.move_mock("/caf\u{00E9}.bin", "/z.bin", 200).await;
    w.mv("/cafe\u{0301}.bin", "/z.bin");
    w.gone("/cafe\u{0301}.bin");
    w.cycle().await;
    back.assert_async().await;
    no_delete.assert_async().await;
}

// ── 1: folders ───────────────────────────────────────────────────────────────

/// `/d` with an online-only file, a hydrated one and an empty subfolder.
fn mixed_folder(w: &World, identity: bool) {
    w.folder("/d", identity);
    w.folder("/d/empty", identity);
    w.file_with("/d/online.bin", "online", true, identity);
    w.file_with("/d/s/local.bin", "local", false, identity);
}

async fn assert_folder_moved(w: &World) {
    for (from, to) in [("/d/online.bin", "/e/online.bin"), ("/d/s/local.bin", "/e/s/local.bin")] {
        assert!(w.db.get_file("root-1", from).unwrap().is_none(), "row left at {from}");
        let row = w.db.get_file("root-1", to).unwrap().unwrap();
        assert_eq!(row.server_version, 4);
        assert_eq!(w.fs.placeholder_path(&w.abs(to)).as_deref(), Some(to));
    }
    assert!(w.db.get_file("root-1", "/e/empty").unwrap().is_some_and(|r| r.is_dir));
    assert!(w.db.get_file("root-1", "/d").unwrap().is_none());
}

#[tokio::test]
async fn a_renamed_folder_is_one_server_move() {
    let mut w = World::new().await;
    mixed_folder(&w, true);
    let mv = w.move_mock("/d", "/e", 200).await;
    let no_delete = w.no_delete().await;

    w.mv("/d", "/e");
    w.gone("/d");
    w.came("/e");
    w.cycle().await;
    w.cycle().await;

    mv.assert_async().await;
    no_delete.assert_async().await;
    assert_folder_moved(&w).await;
    // The feed reports the move back once; it must not be applied again.
    assert!(w.db.take_move_echo("root-1", "/d", "/e").unwrap());
    assert!(!w.db.take_move_echo("root-1", "/d", "/e").unwrap());
}

#[tokio::test]
async fn a_renamed_folder_without_any_identity_is_found_through_its_files() {
    let mut w = World::new().await;
    mixed_folder(&w, false);
    let mv = w.move_mock("/d", "/e", 200).await;
    let no_delete = w.no_delete().await;

    w.mv("/d", "/e");
    w.gone("/d");
    assert!(w.cycle().await, "nothing to locate by: a walk decides");
    w.cycle().await;
    no_delete.assert_async().await;
    w.walk();
    w.cycle().await;
    w.cycle().await;

    mv.assert_async().await;
    no_delete.assert_async().await;
    assert_folder_moved(&w).await;
}

#[tokio::test]
async fn a_folder_without_a_row_of_its_own_is_moved_not_deleted() {
    let mut w = World::new().await;
    w.online("/d/x.bin");
    w.online("/d/y.bin");
    let mv = w.move_mock("/d", "/e", 200).await;
    let no_delete = w.no_delete().await;

    w.mv("/d", "/e");
    w.gone("/d");
    w.came("/e");
    w.cycle().await;
    w.cycle().await;

    mv.assert_async().await;
    no_delete.assert_async().await;
    assert!(w.db.get_file("root-1", "/e/y.bin").unwrap().is_some());
}

#[tokio::test]
async fn a_file_moved_out_of_a_deleted_folder_is_moved_first() {
    let mut w = World::new().await;
    w.folder("/d", true);
    w.online("/d/keep.bin");
    w.online("/d/drop.bin");
    let mv = w.move_mock("/d/keep.bin", "/keep.bin", 200).await;
    let delete = w.delete_mock("/d").await;

    w.mv("/d/keep.bin", "/keep.bin");
    std::fs::remove_dir_all(w.abs("/d")).unwrap();
    w.gone("/d");
    for _ in 0..3 {
        w.cycle().await;
    }

    mv.assert_async().await;
    delete.assert_async().await;
    w.assert_moved("/d/keep.bin", "/keep.bin");
}

// ── 2: evidence from the placeholder ─────────────────────────────────────────

#[tokio::test]
async fn the_blob_names_the_source_of_a_row_without_identity() {
    let mut w = World::new().await;
    w.file_with("/a.bin", "x", true, false);
    let mv = w.move_mock("/a.bin", "/b.bin", 200).await;
    let no_delete = w.no_delete().await;

    w.mv("/a.bin", "/b.bin");
    w.gone("/a.bin");
    w.came("/b.bin");
    w.cycle().await;
    w.cycle().await;

    mv.assert_async().await;
    no_delete.assert_async().await;
    w.assert_moved("/a.bin", "/b.bin");
}

#[tokio::test]
async fn a_row_without_identity_is_not_deleted_before_a_walk_has_looked() {
    let mut w = World::new().await;
    w.file_with("/a.bin", "x", true, false);
    let mv = w.move_mock("/a.bin", "/b.bin", 200).await;
    let no_delete = w.no_delete().await;

    // `To` is lost.
    w.mv("/a.bin", "/b.bin");
    w.gone("/a.bin");
    for _ in 0..4 {
        assert!(w.cycle().await);
    }
    no_delete.assert_async().await;
    w.walk();
    w.cycle().await;

    mv.assert_async().await;
    no_delete.assert_async().await;
    w.assert_moved("/a.bin", "/b.bin");
}

#[tokio::test]
async fn a_really_deleted_row_without_identity_goes_after_the_walk() {
    let mut w = World::new().await;
    w.file_with("/a.bin", "x", true, false);
    let delete = w.delete_mock("/a.bin").await;

    std::fs::remove_file(w.abs("/a.bin")).unwrap();
    w.gone("/a.bin");
    assert!(w.cycle().await);
    w.walk();
    w.cycle().await;

    delete.assert_async().await;
}

// ── 3: conflicts keep the data ───────────────────────────────────────────────

#[tokio::test]
async fn an_occupied_destination_gives_ours_a_free_name() {
    let mut w = World::new().await;
    w.online("/a.bin");
    let conflict = w.move_mock("/a.bin", "/b.bin", 409).await;
    let _stat = w.stat_mock(&["/a.bin", "/b.bin"], &[("/a.bin", "content of /a.bin"), ("/b.bin", "theirs")]).await;
    let _free = w.stat_mock(&["/b (2).bin"], &[]).await;
    let mv = w.move_mock("/a.bin", "/b (2).bin", 200).await;
    let no_delete = w.no_delete().await;

    w.mv("/a.bin", "/b.bin");
    w.gone("/a.bin");
    w.cycle().await;
    w.cycle().await;

    conflict.assert_async().await;
    mv.assert_async().await;
    no_delete.assert_async().await;
    assert!(w.abs("/b (2).bin").exists() && !w.abs("/b.bin").exists());
    w.assert_moved("/a.bin", "/b (2).bin");
    let retry = w.db.list_due_failed_server_changes(i64::MAX).unwrap();
    assert_eq!(retry[0].server_path, "/b.bin", "their file is fetched");
}

#[tokio::test]
async fn a_source_edited_elsewhere_is_moved_with_its_current_version() {
    let mut w = World::new().await;
    w.online("/a.bin");
    let stale = w.server.mock("PATCH", FILES).match_header("if-match", "3").with_status(409).expect(1).create_async().await;
    let _stat = w.stat_mock(&["/a.bin", "/b.bin"], &[("/a.bin", "edited")]).await;
    let retry = w.server.mock("PATCH", FILES).match_header("if-match", "9").with_status(200).expect(1).create_async().await;
    let no_delete = w.no_delete().await;

    w.mv("/a.bin", "/b.bin");
    w.gone("/a.bin");
    w.cycle().await;

    stale.assert_async().await;
    retry.assert_async().await;
    no_delete.assert_async().await;
    assert!(w.db.list_moves("root-1").unwrap().is_empty());
}

#[tokio::test]
async fn a_move_whose_answer_was_lost_counts_as_done() {
    let mut w = World::new().await;
    w.online("/a.bin");
    let missing = w.move_mock("/a.bin", "/b.bin", 404).await;
    let _stat = w.stat_mock(&["/a.bin", "/b.bin"], &[("/b.bin", "content of /a.bin")]).await;
    let no_delete = w.no_delete().await;

    w.mv("/a.bin", "/b.bin");
    w.gone("/a.bin");
    w.cycle().await;

    missing.assert_async().await;
    no_delete.assert_async().await;
    w.assert_moved("/a.bin", "/b.bin");
}

#[tokio::test]
async fn a_source_gone_on_the_server_keeps_every_local_byte() {
    let mut w = World::new().await;
    w.online("/online.bin");
    w.hydrated("/local.bin");
    let _gone = w.server.mock("PATCH", FILES).with_status(404).expect(2).create_async().await;
    let _a = w.stat_mock(&["/online.bin", "/o2.bin"], &[]).await;
    let _b = w.stat_mock(&["/local.bin", "/l2.bin"], &[]).await;
    let no_delete = w.no_delete().await;

    w.mv("/online.bin", "/o2.bin");
    w.mv("/local.bin", "/l2.bin");
    w.gone("/online.bin");
    w.gone("/local.bin");
    w.cycle().await;
    w.cycle().await;

    no_delete.assert_async().await;
    assert!(w.abs("/o2.bin").exists() && w.abs("/l2.bin").exists());
    assert!(w.db.list_moves("root-1").unwrap().is_empty());
}

#[tokio::test]
async fn an_online_only_file_renamed_onto_another_replaces_it() {
    let mut w = World::new().await;
    w.online("/a.bin");
    w.online("/b.bin");
    let delete = w.delete_mock("/b.bin").await;
    let mv = w.move_mock("/a.bin", "/b.bin", 200).await;

    w.mv("/a.bin", "/b.bin");
    w.gone("/a.bin");
    w.came("/b.bin");
    for _ in 0..3 {
        w.cycle().await;
    }

    delete.assert_async().await;
    mv.assert_async().await;
    let row = w.db.get_file("root-1", "/b.bin").unwrap().unwrap();
    assert_eq!(row.content_hash, blake3::hash(b"content of /a.bin").as_bytes());
}

#[tokio::test]
async fn a_hydrated_file_renamed_onto_another_keeps_the_source_until_it_arrived() {
    let mut w = World::new().await;
    w.hydrated("/a.bin");
    w.hydrated("/b.bin");
    let no_delete = w.no_delete().await;

    w.mv("/a.bin", "/b.bin");
    w.gone("/a.bin");
    w.came("/b.bin");
    for _ in 0..3 {
        w.cycle().await;
    }
    no_delete.assert_async().await;
    assert_eq!(w.db.get_file("root-1", "/b.bin").unwrap().unwrap().sync_status, SyncStatus::Pending);
    no_delete.remove_async().await;

    // The overwrite has been uploaded: now the old path may go.
    let delete = w.delete_mock("/a.bin").await;
    let hash = blake3::hash(b"content of /a.bin");
    w.db.set_synced_with_version("root-1", "/b.bin", hash.as_bytes(), 4).unwrap();
    w.cycle().await;
    w.cycle().await;
    delete.assert_async().await;
}

#[tokio::test]
async fn an_editor_saving_through_a_backup_stays_an_overwrite() {
    let mut w = World::new().await;
    w.hydrated("/doc.txt");
    let moved = w.server.mock("PATCH", FILES).expect(0).create_async().await;
    let no_delete = w.no_delete().await;

    w.mv("/doc.txt", "/doc.txt.bak");
    std::fs::write(w.abs("/doc.txt"), "new text").unwrap();
    w.gone("/doc.txt");
    w.came("/doc.txt.bak");
    w.came("/doc.txt");
    w.cycle().await;
    w.cycle().await;

    moved.assert_async().await;
    no_delete.assert_async().await;
    let row = w.db.get_file("root-1", "/doc.txt").unwrap().unwrap();
    assert_eq!((row.sync_status, row.server_version), (SyncStatus::Pending, 3));
}

#[tokio::test]
async fn a_new_file_at_the_old_name_does_not_cost_the_renamed_online_one() {
    let mut w = World::new().await;
    w.online("/a.bin");
    let mv = w.move_mock("/a.bin", "/b.bin", 200).await;
    let no_delete = w.no_delete().await;

    w.mv("/a.bin", "/b.bin");
    std::fs::write(w.abs("/a.bin"), "brand new").unwrap();
    // `To` is lost, the new file's event is not.
    w.came("/a.bin");
    w.cycle().await;

    mv.assert_async().await;
    no_delete.assert_async().await;
    assert_eq!(w.db.get_file("root-1", "/b.bin").unwrap().unwrap().server_version, 4);
}

// ── 4: real deletions ────────────────────────────────────────────────────────

#[tokio::test]
async fn a_deleted_online_only_file_is_deleted_on_the_second_cycle() {
    let mut w = World::new().await;
    w.online("/a.bin");
    let delete = w.delete_mock("/a.bin").await;

    std::fs::remove_file(w.abs("/a.bin")).unwrap();
    w.gone("/a.bin");
    w.cycle().await;
    assert!(w.db.get_file("root-1", "/a.bin").unwrap().is_some());
    w.cycle().await;

    delete.assert_async().await;
}

#[tokio::test]
async fn a_rename_followed_by_a_delete_moves_then_deletes() {
    let mut w = World::new().await;
    w.online("/a.bin");
    let delete = w.delete_mock("/b.bin").await;
    let mv = w.move_mock("/a.bin", "/b.bin", 200).await;

    w.mv("/a.bin", "/b.bin");
    w.came("/b.bin");
    std::fs::remove_file(w.abs("/b.bin")).unwrap();
    w.gone("/b.bin");
    w.cycle().await;
    w.cycle().await;

    mv.assert_async().await;
    delete.assert_async().await;
}

#[tokio::test]
async fn moving_out_of_the_folder_or_into_the_recycle_bin_deletes() {
    let mut w = World::new().await;
    w.online("/out.bin");
    w.online("/bin.bin");
    let out = w.delete_mock("/out.bin").await;
    let bin = w.delete_mock("/bin.bin").await;

    std::fs::rename(w.abs("/out.bin"), w.tmp.path().join("out.bin")).unwrap();
    w.mv("/bin.bin", "/$Recycle.Bin/x.bin");
    w.gone("/out.bin");
    w.gone("/bin.bin");
    w.cycle().await;
    w.cycle().await;

    out.assert_async().await;
    bin.assert_async().await;
}

#[tokio::test]
async fn an_online_only_file_moved_into_another_sync_folder_keeps_its_server_copy() {
    let mut w = World::new().await;
    w.online("/a.bin");
    let other = w.tmp.path().join("other");
    std::fs::create_dir(&other).unwrap();
    w.db.upsert_sync_root("root-2", "O", &other.to_string_lossy(), "srv-2", "on_demand", false, "owned").unwrap();
    let no_delete = w.no_delete().await;

    std::fs::rename(w.abs("/a.bin"), other.join("a.bin")).unwrap();
    w.gone("/a.bin");
    for _ in 0..3 {
        w.cycle().await;
    }
    w.walk();
    w.cycle().await;

    no_delete.assert_async().await;
}

#[tokio::test]
async fn renames_do_not_count_toward_the_bulk_delete_guard() {
    let mut w = World::new().await;
    for i in 0..20 {
        w.online(&format!("/f{i}.bin"));
    }
    let _moves = w.server.mock("PATCH", FILES).with_status(200).expect(20).create_async().await;
    let no_delete = w.no_delete().await;

    for i in 0..20 {
        w.mv(&format!("/f{i}.bin"), &format!("/g{i}.bin"));
    }
    w.walk();
    assert_eq!(w.db.count_pending_deletes("root-1").unwrap(), 0);
    w.cycle().await;
    no_delete.assert_async().await;

    for i in 0..20 {
        std::fs::remove_file(w.abs(&format!("/g{i}.bin"))).unwrap();
        w.gone(&format!("/g{i}.bin"));
    }
    moves::resolve_vacated(&w.db, &*w.fs, &w.root).unwrap();
    moves::resolve_vacated(&w.db, &*w.fs, &w.root).unwrap();
    assert_eq!(w.db.count_pending_deletes("root-1").unwrap(), 20);
}

#[tokio::test]
async fn server_removals_and_read_only_roots_stage_nothing() {
    let mut w = World::new().await;
    w.online("/a.bin");
    let moved = w.server.mock("PATCH", FILES).expect(0).create_async().await;
    let no_delete = w.no_delete().await;

    crate::sync::mark_server_initiated_remove(&w.removes, "root-1", "/a.bin");
    std::fs::rename(w.abs("/a.bin"), w.tmp.path().join("away")).unwrap();
    w.gone("/a.bin");
    assert_eq!(w.db.get_file("root-1", "/a.bin").unwrap().unwrap().sync_status, SyncStatus::Synced);

    std::fs::rename(w.tmp.path().join("away"), w.abs("/b.bin")).unwrap();
    w.root.read_only = true;
    w.gone("/a.bin");
    w.came("/b.bin");
    w.walk_if_writable();
    assert!(w.db.get_file("root-1", "/a.bin").unwrap().is_some());
    assert!(w.db.list_moves("root-1").unwrap().is_empty());
    moved.assert_async().await;
    no_delete.assert_async().await;
}

impl World {
    fn walk_if_writable(&self) {
        // `reconcile_local` returns early for read-only roots.
        if !self.root.read_only {
            self.walk();
        }
    }
}

// ── 5: identities ────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_walk_fills_missing_identities_of_files_and_folders() {
    let w = World::new().await;
    w.folder("/d", false);
    w.file_with("/d/online.bin", "online", true, false);
    w.file_with("/d/local.bin", "local", false, false);
    // Stores the path of a row that is gone from there: it may be that one.
    w.file_with("/elsewhere.bin", "elsewhere", true, false);
    w.file_with("/copy.bin", "copy", true, false);
    w.mv("/elsewhere.bin", "/away.tmp");
    w.fs.placeholder(&w.abs("/copy.bin"), "/elsewhere.bin", true);

    w.walk();

    for rel in ["/d", "/d/online.bin", "/d/local.bin"] {
        let row = w.db.get_file("root-1", rel).unwrap().unwrap();
        assert_eq!(row.file_identity, Some(w.fs.identity(&w.abs(rel)).unwrap()), "{rel}");
        assert_eq!(row.sync_status, SyncStatus::Synced);
    }
    assert!(w.db.get_file("root-1", "/copy.bin").unwrap().unwrap().file_identity.is_none());
}

// ── 6: what the old bug left behind ──────────────────────────────────────────

#[tokio::test]
async fn an_orphaned_placeholder_is_left_alone() {
    let mut w = World::new().await;
    std::fs::write(w.abs("/orphan.bin"), "x").unwrap();
    w.fs.placeholder(&w.abs("/orphan.bin"), "/deleted-long-ago.bin", true);
    let moved = w.server.mock("PATCH", FILES).expect(0).create_async().await;
    let no_delete = w.no_delete().await;

    w.walk();
    w.came("/orphan.bin");
    w.cycle().await;
    w.cycle().await;

    moved.assert_async().await;
    no_delete.assert_async().await;
    assert!(w.abs("/orphan.bin").exists());
    assert!(w.db.get_file("root-1", "/orphan.bin").unwrap().is_none());
}

#[tokio::test]
async fn replacing_a_legacy_row_with_an_online_only_file_waits_for_a_walk() {
    let mut w = World::new().await;
    w.file_with("/a.bin", "aaa", true, false);
    w.file_with("/b.bin", "bbbbb", true, false);
    let early = w.no_delete().await;

    w.mv("/a.bin", "/b.bin");
    w.gone("/a.bin");
    w.cycle().await;
    assert!(w.cycle().await);
    early.assert_async().await;
    early.remove_async().await;

    let delete = w.delete_mock("/b.bin").await;
    let mv = w.move_mock("/a.bin", "/b.bin", 200).await;
    for _ in 0..3 {
        w.walk();
        w.cycle().await;
    }
    delete.assert_async().await;
    mv.assert_async().await;
}

#[tokio::test]
async fn a_refused_folder_move_leaves_a_file_moving_into_it_its_version() {
    let mut w = World::new().await;
    w.hydrated("/c.bin");
    w.hydrated("/d/a.bin");
    w.folder("/d", true);
    let _refused = w.move_mock("/d", "/e", 404).await;
    let _folder = w.stat_mock(&["/d", "/e"], &[]).await;
    // Asked only by a row that has lost its version.
    let _source = w.stat_mock(&["/c.bin"], &[("/c.bin", "content of /c.bin")]).await;
    let mv = w.move_mock("/c.bin", "/e/c.bin", 200).await;

    w.mv("/d", "/e");
    w.gone("/d");
    w.mv("/c.bin", "/e/c.bin");
    w.gone("/c.bin");
    w.cycle().await;

    mv.assert_async().await;
    let version = |rel: &str| w.db.get_file("root-1", rel).unwrap().unwrap().server_version;
    assert_eq!(version("/e/a.bin"), -1, "the server never got the folder's file there");
    assert_eq!(version("/e/c.bin"), 4);
}

#[tokio::test]
async fn an_occupied_folder_destination_is_not_mistaken_for_a_finished_move() {
    let mut w = World::new().await;
    w.online("/d/x.bin");
    w.folder("/d", true);
    let conflict = w.move_mock("/d", "/e", 409).await;
    let _stat = w.stat_mock(&["/d", "/e"], &[("/e", "theirs")]).await;
    let _free = w.stat_mock(&["/e (2)"], &[]).await;
    let mv = w.move_mock("/d", "/e (2)", 200).await;
    let no_delete = w.no_delete().await;

    w.mv("/d", "/e");
    w.gone("/d");
    w.cycle().await;

    conflict.assert_async().await;
    mv.assert_async().await;
    no_delete.assert_async().await;
    assert!(w.db.get_file("root-1", "/e (2)/x.bin").unwrap().is_some());
}

#[tokio::test]
async fn new_files_staged_at_the_destination_stay_queued_through_the_move() {
    let w = World::new().await;
    w.db.upsert_file("root-1", "/e/new.txt", 1, 1, b"h", SyncStatus::Pending, None).unwrap();
    w.db.upsert_file("root-1", "/d/x.bin", 1, 1, b"h", SyncStatus::Synced, Some(b"h")).unwrap();
    w.db.record_move("root-1", "/d", "/e", true, true).unwrap();
    assert!(w.db.get_file("root-1", "/e/new.txt").unwrap().is_some());
    assert!(w.db.get_file("root-1", "/e/x.bin").unwrap().is_some());
}

/// The same with no event at all: the walk that first misses the row must not
/// be the one that confirms it gone.
#[tokio::test]
async fn a_legacy_online_only_file_renamed_onto_another_unseen_is_not_lost() {
    let mut w = World::new().await;
    w.file_with("/a.bin", "aaa", true, false);
    w.online("/b.bin");
    let delete = w.delete_mock("/b.bin").await;
    let mv = w.move_mock("/a.bin", "/b.bin", 200).await;

    w.mv("/a.bin", "/b.bin");
    for _ in 0..4 {
        w.walk();
        w.cycle().await;
    }
    delete.assert_async().await;
    mv.assert_async().await;
}

// ── deletions found by the walk, where files can be located ──────────────────

#[tokio::test]
async fn a_nested_deletion_found_by_the_walk_is_judged_before_it_is_a_delete() {
    let w = World::new().await;
    w.folder("/a", true);
    w.folder("/a/b", true);
    w.hydrated("/a/b/keep.txt");
    w.hydrated("/a/b/gone.txt");
    let status = |rel| w.db.get_file("root-1", rel).unwrap().unwrap().sync_status;

    std::fs::remove_file(w.abs("/a/b/gone.txt")).unwrap();
    w.walk();
    assert_eq!(status("/a/b/gone.txt"), SyncStatus::Disappeared);

    // At most the second look (ADR-0063).
    for _ in 0..2 {
        moves::resolve_vacated(&w.db, &*w.fs, &w.root).unwrap();
    }
    assert_eq!(status("/a/b/gone.txt"), SyncStatus::PendingDelete);
    assert_eq!(status("/a/b/keep.txt"), SyncStatus::Synced);
}

// ── in-sync state, blocked journal, unknown versions ─────────────────────────

impl World {
    fn marked(&self, rel: &str) -> Option<bool> {
        let id = self.fs.identity(&self.abs(rel)).unwrap();
        // Gone with a write or a rename, as Windows takes it away.
        let ever = self.fs.marked.lock().unwrap().contains_key(&id);
        ever.then(|| crate::sync::local_fs::LocalFs::is_in_sync(&*self.fs, &self.abs(rel)))
    }
}

#[tokio::test]
async fn an_edited_and_renamed_file_is_not_marked_in_sync() {
    let mut w = World::new().await;
    w.hydrated("/edited.bin");
    w.hydrated("/same.bin");
    w.online("/online.bin");
    let _a = w.move_mock("/edited.bin", "/edited2.bin", 200).await;
    let _b = w.move_mock("/same.bin", "/same2.bin", 200).await;
    let _c = w.move_mock("/online.bin", "/online2.bin", 200).await;

    std::fs::write(w.abs("/edited.bin"), "a longer edit not uploaded yet").unwrap();
    for (from, to) in [
        ("/edited.bin", "/edited2.bin"), ("/same.bin", "/same2.bin"), ("/online.bin", "/online2.bin"),
    ] {
        w.mv(from, to);
        w.gone(from);
        w.came(to);
    }
    w.cycle().await;

    let row = w.db.get_file("root-1", "/edited2.bin").unwrap().unwrap();
    assert_eq!(row.sync_status, SyncStatus::Pending);
    assert_eq!(w.marked("/edited2.bin"), Some(false));
    assert_eq!(w.marked("/same2.bin"), Some(true));
    assert_eq!(w.marked("/online2.bin"), Some(true));
}

#[tokio::test]
async fn a_rename_onwards_from_an_occupied_name_is_folded_into_one_move() {
    let mut w = World::new().await;
    w.online("/a.bin");
    // Offline for the first rename, so both are journaled when b is found taken.
    let offline = w.move_mock("/a.bin", "/b.bin", 503).await;
    w.mv("/a.bin", "/b.bin");
    w.gone("/a.bin");
    w.came("/b.bin");
    w.cycle().await;
    offline.assert_async().await;
    offline.remove_async().await;
    for (from, to) in [("/b.bin", "/c.bin"), ("/c.bin", "/d.bin")] {
        w.mv(from, to);
        w.gone(from);
        w.came(to);
    }

    let conflict = w.move_mock("/a.bin", "/b.bin", 409).await;
    let _stat = w.stat_mock(&["/a.bin", "/b.bin"], &[("/a.bin", "ours"), ("/b.bin", "theirs")]).await;
    let folded = w.move_mock("/a.bin", "/c.bin", 200).await;
    let onwards = w.move_mock("/c.bin", "/d.bin", 200).await;
    let no_delete = w.no_delete().await;
    w.cycle().await;
    w.cycle().await;

    conflict.assert_async().await;
    folded.assert_async().await;
    onwards.assert_async().await;
    no_delete.assert_async().await;
    assert!(!moves::has_remote_work(&w.db, "root-1"), "the pull is free again");
    assert!(w.db.list_moves("root-1").unwrap().is_empty());
    assert!(w.abs("/d.bin").exists());
    assert!(w.db.get_file("root-1", "/d.bin").unwrap().is_some());
}

#[tokio::test]
async fn an_occupied_name_in_a_folder_renamed_later_gets_a_free_one() {
    let mut w = World::new().await;
    w.folder("/dir", true);
    w.online("/dir/keep.bin");
    w.online("/a.bin");
    let offline = w.move_mock("/a.bin", "/dir/b.bin", 503).await;
    w.mv("/a.bin", "/dir/b.bin");
    w.gone("/a.bin");
    w.came("/dir/b.bin");
    w.cycle().await;
    offline.assert_async().await;
    offline.remove_async().await;
    w.mv("/dir", "/dir2");
    w.gone("/dir");
    w.came("/dir2");

    let conflict = w.move_mock("/a.bin", "/dir/b.bin", 409).await;
    let _stat = w
        .stat_mock(&["/a.bin", "/dir/b.bin"], &[("/a.bin", "ours"), ("/dir/b.bin", "theirs")])
        .await;
    let _free = w.stat_mock(&["/dir/b (2).bin"], &[]).await;
    let mv = w.move_mock("/a.bin", "/dir/b (2).bin", 200).await;
    let folder = w.move_mock("/dir", "/dir2", 200).await;
    let no_delete = w.no_delete().await;
    w.cycle().await;
    w.cycle().await;

    conflict.assert_async().await;
    mv.assert_async().await;
    folder.assert_async().await;
    no_delete.assert_async().await;
    assert!(!moves::has_remote_work(&w.db, "root-1"), "the pull is free again");
    assert!(w.abs("/dir2/b (2).bin").exists());
    assert!(!w.abs("/dir2/b.bin").exists());
    assert!(w.db.get_file("root-1", "/dir2/b (2).bin").unwrap().is_some());
    assert_eq!(w.fs.placeholder_path(&w.abs("/dir2/b (2).bin")).as_deref(), Some("/dir2/b (2).bin"));
}

#[tokio::test]
async fn renaming_back_from_an_occupied_name_leaves_nothing_to_send() {
    let mut w = World::new().await;
    w.online("/a.bin");
    let offline = w.move_mock("/a.bin", "/b.bin", 503).await;
    w.mv("/a.bin", "/b.bin");
    w.gone("/a.bin");
    w.came("/b.bin");
    w.cycle().await;
    offline.assert_async().await;
    offline.remove_async().await;
    w.mv("/b.bin", "/a.bin");
    w.gone("/b.bin");
    w.came("/a.bin");

    let conflict = w.move_mock("/a.bin", "/b.bin", 409).await;
    let _stat = w.stat_mock(&["/a.bin", "/b.bin"], &[("/a.bin", "ours"), ("/b.bin", "theirs")]).await;
    let no_delete = w.no_delete().await;
    w.cycle().await;

    conflict.assert_async().await;
    no_delete.assert_async().await;
    assert!(w.db.list_moves("root-1").unwrap().is_empty());
    assert!(w.db.get_file("root-1", "/a.bin").unwrap().is_some());
}

/// `c` is only free after the operation in between, so the chain cannot be
/// folded and goes through a free name.
#[tokio::test]
async fn a_chain_that_cannot_be_folded_still_gets_through() {
    let mut w = World::new().await;
    w.online("/a.bin");
    w.online("/c.bin");
    let offline = w.move_mock("/a.bin", "/b.bin", 503).await;
    w.mv("/a.bin", "/b.bin");
    w.gone("/a.bin");
    w.came("/b.bin");
    w.cycle().await;
    offline.assert_async().await;
    offline.remove_async().await;
    for (from, to) in [("/c.bin", "/d.bin"), ("/b.bin", "/c.bin")] {
        w.mv(from, to);
        w.gone(from);
        w.came(to);
    }

    let conflict = w.move_mock("/a.bin", "/b.bin", 409).await;
    let _stat = w.stat_mock(&["/a.bin", "/b.bin"], &[("/a.bin", "ours"), ("/b.bin", "theirs")]).await;
    let _free = w.stat_mock(&["/b (2).bin"], &[]).await;
    let first = w.move_mock("/a.bin", "/b (2).bin", 200).await;
    let second = w.move_mock("/c.bin", "/d.bin", 200).await;
    let third = w.move_mock("/b (2).bin", "/c.bin", 200).await;
    let no_delete = w.no_delete().await;
    w.cycle().await;

    for mock in [conflict, first, second, third, no_delete] {
        mock.assert_async().await;
    }
    assert!(w.db.list_moves("root-1").unwrap().is_empty());
    assert!(w.abs("/c.bin").exists() && w.abs("/d.bin").exists());
}

#[tokio::test]
async fn a_move_of_a_file_without_a_version_asks_for_it_first() {
    let mut w = World::new().await;
    w.online("/a.bin");
    w.db.set_server_version("root-1", "/a.bin", -1).unwrap();
    let _stat = w.stat_mock(&["/a.bin"], &[("/a.bin", "ours")]).await;
    let mv = w
        .server
        .mock("PATCH", FILES)
        .match_header("if-match", Matcher::Regex("^[0-9]+$".into()))
        .with_status(200)
        .expect(1)
        .create_async()
        .await;

    w.mv("/a.bin", "/b.bin");
    w.gone("/a.bin");
    w.came("/b.bin");
    w.cycle().await;

    mv.assert_async().await;
    assert!(w.db.list_moves("root-1").unwrap().is_empty());
}

#[tokio::test]
async fn a_move_of_a_file_without_a_version_and_without_source_is_not_sent() {
    let mut w = World::new().await;
    w.online("/a.bin");
    w.db.set_server_version("root-1", "/a.bin", -1).unwrap();
    let _stat = w.stat_mock(&["/a.bin"], &[]).await;
    let _both = w.stat_mock(&["/a.bin", "/b.bin"], &[]).await;
    let patch = w.server.mock("PATCH", FILES).expect(0).create_async().await;
    let no_delete = w.no_delete().await;

    w.mv("/a.bin", "/b.bin");
    w.gone("/a.bin");
    w.came("/b.bin");
    w.cycle().await;

    patch.assert_async().await;
    no_delete.assert_async().await;
    assert!(w.db.list_moves("root-1").unwrap().is_empty());
    assert!(w.abs("/b.bin").exists());
}

// ── hydration while a placeholder still stores its old path ──────────────────

impl World {
    /// What the callback asks for when Windows reads the file at `at`.
    fn hydrate(&self, blob: &str, at: &str) -> Option<(String, Option<i64>)> {
        let id = self.fs.identity(&self.abs(at)).unwrap();
        let file_id = i64::from_le_bytes(id[8..16].try_into().unwrap());
        let on_disk = self.abs(at).to_string_lossy().into_owned();
        moves::hydration_target(&self.db, "srv-1", blob, &on_disk, file_id)
    }

    /// Journal a local move of a file that exists, finished on the server or not.
    fn journal(&self, from: &str, to: &str, done: bool) {
        self.mv(from, to);
        assert!(self.db.record_move("root-1", from, to, self.abs(to).is_dir(), true).unwrap());
        if done {
            let op = self.db.list_moves("root-1").unwrap().pop().unwrap();
            self.db.finish_move(op.id).unwrap();
        }
    }
}

#[tokio::test]
async fn hydration_without_a_journal_asks_for_the_stored_path() {
    let w = World::new().await;
    w.online("/a.bin");
    assert_eq!(w.hydrate("/a.bin", "/a.bin"), Some(("/a.bin".into(), Some(3))));
}

#[tokio::test]
async fn hydration_follows_finished_moves_only() {
    let w = World::new().await;
    w.online("/a.bin");
    w.journal("/a.bin", "/b.bin", false);
    // The server still has it at the old path; the row is at the new one.
    assert_eq!(w.hydrate("/a.bin", "/b.bin"), Some(("/a.bin".into(), Some(3))));
    let op = w.db.list_moves("root-1").unwrap().pop().unwrap();
    w.db.finish_move(op.id).unwrap();
    assert_eq!(w.hydrate("/a.bin", "/b.bin"), Some(("/b.bin".into(), Some(3))));
    // A chain with the second step still owed.
    w.journal("/b.bin", "/c.bin", false);
    assert_eq!(w.hydrate("/a.bin", "/c.bin"), Some(("/b.bin".into(), Some(3))));
}

#[tokio::test]
async fn hydration_follows_a_moved_folder() {
    let w = World::new().await;
    w.folder("/d", true);
    w.online("/d/x.bin");
    w.journal("/d", "/e", true);
    assert_eq!(w.hydrate("/d/x.bin", "/e/x.bin"), Some(("/e/x.bin".into(), Some(3))));
}

#[tokio::test]
async fn a_new_file_under_the_old_name_keeps_its_own_content() {
    let w = World::new().await;
    w.online("/a.bin");
    w.journal("/a.bin", "/b.bin", true);
    w.online("/a.bin");
    w.db.upsert_synced_with_version("root-1", "/a.bin", 1, 0, b"new", 7).unwrap();

    assert_eq!(w.hydrate("/a.bin", "/b.bin"), Some(("/b.bin".into(), Some(3))));
    assert_eq!(w.hydrate("/a.bin", "/a.bin"), Some(("/a.bin".into(), Some(7))));
    // The new one renamed again, not journaled yet: still known by identity.
    w.mv("/a.bin", "/z.bin");
    assert_eq!(w.hydrate("/a.bin", "/z.bin"), Some(("/a.bin".into(), Some(7))));
    // Without identities the place decides, and elsewhere nothing does.
    w.db.set_file_identity("root-1", "/a.bin", b"other").unwrap();
    w.db.set_file_identity("root-1", "/b.bin", b"other").unwrap();
    assert_eq!(w.hydrate("/a.bin", "/b.bin"), Some(("/b.bin".into(), Some(3))));
    assert_eq!(w.hydrate("/a.bin", "/z.bin"), None);
}

#[tokio::test]
async fn hydration_without_a_reported_location_decides_by_blob_and_identity() {
    let w = World::new().await;
    w.online("/a.bin");
    w.journal("/a.bin", "/b.bin", true);
    let id = w.fs.identity(&w.abs("/b.bin")).unwrap();
    let file_id = i64::from_le_bytes(id[8..16].try_into().unwrap());
    let target = moves::hydration_target(&w.db, "srv-1", "/a.bin", "", file_id);
    assert_eq!(target, Some(("/b.bin".into(), Some(3))));
}

#[tokio::test]
async fn hydration_without_a_stored_path_goes_by_the_location() {
    let w = World::new().await;
    w.online("/a.bin");
    // Windows reports the location without the drive letter.
    let at = w.abs("/a.bin").to_string_lossy().into_owned();
    let at = at.split_once(':').map_or(at.as_str(), |(_, rest)| rest);
    let ask = |at: &str| moves::hydration_target(&w.db, "srv-1", "", at, 0);
    assert_eq!(ask(at), Some(("/a.bin".into(), Some(3))));
    assert_eq!(ask(""), None);
    assert_eq!(ask("/elsewhere/a.bin"), None);
    // While the move there is owed, the server has something else or nothing.
    w.journal("/a.bin", "/b.bin", false);
    assert_eq!(ask(&at.replace("a.bin", "b.bin")), None);
}

#[tokio::test]
async fn a_refused_repointing_keeps_the_entry_and_blocks_nothing() {
    let mut w = World::new().await;
    w.online("/a.bin");
    let mv = w.move_mock("/a.bin", "/b.bin", 200).await;
    w.fs.refuse.store(true, std::sync::atomic::Ordering::Relaxed);

    w.mv("/a.bin", "/b.bin");
    w.gone("/a.bin");
    w.came("/b.bin");
    w.cycle().await;
    w.cycle().await;

    mv.assert_async().await;
    assert!(!moves::has_remote_work(&w.db, "root-1"), "the pull is not held");
    assert!(moves::held_paths(&w.db, "root-1").unwrap().is_empty(), "uploads are not held");
    assert_eq!(w.db.list_moves("root-1").unwrap().len(), 1);
    assert_eq!(w.hydrate("/a.bin", "/b.bin"), Some(("/b.bin".into(), Some(4))));

    w.fs.refuse.store(false, std::sync::atomic::Ordering::Relaxed);
    w.cycle().await;
    w.assert_moved("/a.bin", "/b.bin");
}

// ── a folder taking the place of a deleted one ───────────────────────────────

/// What the server lists directly in `dir`.
async fn list_mock(w: &mut World, dir: &str, files: &[&str]) -> Mock {
    let entries: Vec<_> = files.iter().map(|f| serde_json::json!({"path": f, "is_dir": false})).collect();
    w.server
        .mock("GET", FILES)
        .match_query(Matcher::UrlEncoded("path".into(), dir.into()))
        .with_header("content-type", "application/json")
        .with_body(serde_json::json!({"entries": entries, "next_cursor": ""}).to_string())
        .create_async()
        .await
}

/// `/altord` goes to the recycle bin and `/neuord` takes its name.
fn replace_folder(w: &World) {
    w.folder("/altord", true);
    w.file_with("/altord/x2.bin", "old x2", true, true);
    w.file_with("/altord/y1.bin", "old y1", false, true);
    w.file_with("/altord/y2.bin", "old y2", false, true);
    w.folder("/neuord", true);
    w.folder("/neuord/sub", true);
    w.file_with("/neuord/x2.bin", "new x2", true, true);
    w.file_with("/neuord/y2.bin", "new y2", false, true);

    std::fs::rename(w.abs("/altord"), w.tmp.path().join("bin")).unwrap();
    w.gone("/altord");
    w.mv("/neuord", "/altord");
    w.gone("/neuord");
    w.came("/altord");
}

/// Cycles until the upload of `y2` over the old one is all that is left, stands
/// in for it, and goes on until nothing is owed.
async fn settle_folder(w: &World) {
    for _ in 0..3 {
        w.cycle().await;
    }
    let hash = blake3::hash(b"new y2");
    w.db.upsert_synced_with_version("root-1", "/altord/y2.bin", 6, 0, hash.as_bytes(), 4).unwrap();
    w.db.set_file_identity("root-1", "/altord/y2.bin", &w.fs.identity(&w.abs("/altord/y2.bin")).unwrap()).unwrap();
    for _ in 0..5 {
        w.cycle().await;
    }
    assert!(w.db.list_moves("root-1").unwrap().is_empty());
    let mut rows: Vec<(String, SyncStatus)> = w.db
        .list_all_files("root-1")
        .unwrap()
        .into_iter()
        .map(|r| (r.path, r.sync_status))
        .collect();
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    let want = ["/altord", "/altord/sub", "/altord/x2.bin", "/altord/y2.bin"];
    assert_eq!(rows.iter().map(|r| r.0.as_str()).collect::<Vec<_>>(), want, "{rows:?}");
    assert!(rows.iter().all(|r| r.1 == SyncStatus::Synced), "{rows:?}");
}

#[tokio::test]
async fn a_folder_renamed_onto_a_deleted_one_settles_completely() {
    let mut w = World::new().await;
    let file = w.move_mock("/neuord/x2.bin", "/altord/x2.bin", 200).await;
    let sub = w.move_mock("/neuord/sub", "/altord/sub", 200).await;
    let replaced = w.delete_mock("/altord/x2.bin").await;
    let dropped = w.delete_mock("/altord/y1.bin").await;
    let arrived = w.delete_mock("/neuord/y2.bin").await;
    let listing = list_mock(&mut w, "/neuord", &[]).await;
    let folder = w.delete_mock("/neuord").await;
    let kept = w.server
        .mock("DELETE", FILES)
        .match_query(Matcher::UrlEncoded("path".into(), "/altord".into()))
        .expect(0)
        .create_async()
        .await;
    replace_folder(&w);
    settle_folder(&w).await;
    for mock in [file, sub, replaced, dropped, arrived, listing, folder, kept] {
        mock.assert_async().await;
    }
}

#[tokio::test]
async fn an_emptied_folder_stays_on_a_server_that_has_more_in_it() {
    let mut w = World::new().await;
    for (from, to) in [("/neuord/x2.bin", "/altord/x2.bin"), ("/neuord/sub", "/altord/sub")] {
        w.move_mock(from, to, 200).await;
    }
    for rel in ["/altord/x2.bin", "/altord/y1.bin", "/neuord/y2.bin"] {
        w.delete_mock(rel).await;
    }
    let listing = list_mock(&mut w, "/neuord", &["/neuord/from-elsewhere.bin"]).await;
    let folder = w.server
        .mock("DELETE", FILES)
        .match_query(Matcher::UrlEncoded("path".into(), "/neuord".into()))
        .expect(0)
        .create_async()
        .await;
    replace_folder(&w);
    settle_folder(&w).await;
    listing.assert_async().await;
    folder.assert_async().await;
}

// ── a swap caught half way ───────────────────────────────────────────────────

const PARKED: &str = "/s2.txt.privasync-swap-1";

/// The names of an online `s1` and a local `s2` swapped, the client caught
/// between parking `s2` and moving `s1` onto it: the watcher's `To` for the new
/// `s1` then finds the old row, moves it on and stages a new file.
fn swap_caught_half_way(w: &World) {
    w.online("/s1.txt");
    w.hydrated("/s2.txt");
    w.mv("/s1.txt", "/tmp-name");
    w.mv("/s2.txt", "/s1.txt");
    w.mv("/tmp-name", "/s2.txt");
    w.gone("/s1.txt");
    w.gone("/s2.txt");
    assert!(w.db.record_move("root-1", "/s2.txt", PARKED, false, true).unwrap());
    w.db.set_status("root-1", PARKED, SyncStatus::Disappeared).unwrap();
}

async fn assert_swapped(w: &mut World, mocks: [Mock; 3]) {
    for _ in 0..3 {
        w.cycle().await;
    }
    for mock in mocks {
        mock.assert_async().await;
    }
    assert!(w.db.get_file("root-1", PARKED).unwrap().is_none());
    assert!(w.db.list_moves("root-1").unwrap().is_empty());
    for (rel, was) in [("/s1.txt", "/s2.txt"), ("/s2.txt", "/s1.txt")] {
        let row = w.db.get_file("root-1", rel).unwrap().unwrap();
        assert_eq!(row.content_hash, blake3::hash(format!("content of {was}").as_bytes()).as_bytes());
        assert_eq!(row.sync_status, SyncStatus::Synced, "{rel}");
    }
}

async fn swap_mocks(w: &mut World) -> [Mock; 3] {
    [
        w.move_mock("/s2.txt", PARKED, 200).await,
        w.move_mock("/s1.txt", "/s2.txt", 200).await,
        w.move_mock(PARKED, "/s1.txt", 200).await,
    ]
}

#[tokio::test]
async fn an_event_for_the_new_name_moves_the_rows_instead_of_staging_over_one() {
    let mut w = World::new().await;
    let mocks = swap_mocks(&mut w).await;
    let no_delete = w.no_delete().await;
    swap_caught_half_way(&w);
    w.came("/s1.txt");
    assert_eq!(w.db.get_file("root-1", "/s1.txt").unwrap().unwrap().server_version, 3);

    assert_swapped(&mut w, mocks).await;
    no_delete.assert_async().await;
}

#[tokio::test]
async fn a_parked_row_takes_over_the_file_staged_as_new() {
    let mut w = World::new().await;
    let mocks = swap_mocks(&mut w).await;
    let no_delete = w.no_delete().await;
    swap_caught_half_way(&w);
    w.db.record_move("root-1", "/s1.txt", "/s2.txt", false, true).unwrap();
    w.db.upsert_file("root-1", "/s1.txt", 19, 0, b"new", SyncStatus::Pending, None).unwrap();
    w.db.set_file_identity("root-1", "/s1.txt", &w.fs.identity(&w.abs("/s1.txt")).unwrap()).unwrap();

    // Before the batch goes out.
    let mut batch = w.db.list_pending_batch("root-1", 10).unwrap();
    moves::prepare_upload_batch(&w.db, &*w.fs, &w.root, &mut batch);
    assert!(batch.is_empty(), "{batch:?}");
    assert_eq!(w.db.get_file("root-1", "/s1.txt").unwrap().unwrap().server_version, 3);

    assert_swapped(&mut w, mocks).await;
    no_delete.assert_async().await;
}

#[tokio::test]
async fn a_parked_row_whose_file_is_gone_is_deleted() {
    let mut w = World::new().await;
    let parked = w.move_mock("/s2.txt", PARKED, 200).await;
    let delete = w.delete_mock(PARKED).await;
    w.hydrated("/s2.txt");
    w.db.record_move("root-1", "/s2.txt", PARKED, false, true).unwrap();
    w.db.set_status("root-1", PARKED, SyncStatus::Disappeared).unwrap();
    std::fs::remove_file(w.abs("/s2.txt")).unwrap();
    for _ in 0..3 {
        w.cycle().await;
    }
    parked.assert_async().await;
    delete.assert_async().await;
    assert!(w.db.get_file("root-1", PARKED).unwrap().is_none());
}

// ── edited and renamed ───────────────────────────────────────────────────────

/// An editor that drops the placeholder leaves only the identity to go by.
#[tokio::test]
async fn an_edited_and_renamed_file_stays_the_same_file_on_the_server() {
    for (edit_first, to_event) in [(true, true), (false, true), (true, false), (false, false)] {
        let mut w = World::new().await;
        w.hydrated("/a.bin");
        let mv = w.move_mock("/a.bin", "/b.bin", 200).await;
        let no_delete = w.no_delete().await;
        let id = w.fs.identity(&w.abs("/a.bin")).unwrap();

        if edit_first {
            std::fs::write(w.abs("/a.bin"), "edited, and longer").unwrap();
        }
        w.mv("/a.bin", "/b.bin");
        if !edit_first {
            std::fs::write(w.abs("/b.bin"), "edited, and longer").unwrap();
        }
        w.fs.blobs.lock().unwrap().remove(&id);
        w.gone("/a.bin");
        if to_event {
            w.came("/b.bin");
        }
        w.cycle().await;
        w.cycle().await;

        mv.assert_async().await;
        no_delete.assert_async().await;
        let row = w.db.get_file("root-1", "/b.bin").unwrap().unwrap();
        assert_eq!((row.sync_status, row.server_version), (SyncStatus::Pending, 4), "{edit_first} {to_event}");
        assert!(w.db.get_file("root-1", "/a.bin").unwrap().is_none());
    }
}

// ── two names swapped without a pause ────────────────────────────────────────

/// `a` and `b` swapped through a third name, and only then heard of.
#[tokio::test]
async fn a_swap_of_local_and_online_keeps_both_contents_however_it_is_noticed() {
    for (a_online, by_walk, same_size) in [false, true]
        .into_iter()
        .flat_map(|a| [false, true].map(|w| (a, w)))
        .flat_map(|(a, w)| [false, true].map(|s| (a, w, s)))
    {
        let case = format!("a online {a_online}, walk {by_walk}, same size and mtime {same_size}");
        let mut w = World::new().await;
        let (one, two) = ("content one", if same_size { "content two" } else { "content number two" });
        w.file_with("/a.bin", one, a_online, true);
        w.file_with("/b.bin", two, !a_online, true);
        if same_size {
            let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
            for (rel, content) in [("/a.bin", one), ("/b.bin", two)] {
                std::fs::File::options().write(true).open(w.abs(rel)).unwrap().set_modified(time).unwrap();
                let hash = blake3::hash(content.as_bytes());
                w.db.upsert_synced_with_version("root-1", rel, content.len() as i64, 1_700_000_000, hash.as_bytes(), 3).unwrap();
            }
        }
        let any_move = w.server.mock("PATCH", FILES).with_status(200).expect_at_least(3).create_async().await;
        let no_delete = w.no_delete().await;

        w.mv("/a.bin", "/tmp-name");
        w.mv("/b.bin", "/a.bin");
        w.mv("/tmp-name", "/b.bin");
        if by_walk {
            w.walk();
        } else {
            w.gone("/a.bin");
            w.came("/a.bin");
            w.gone("/b.bin");
            w.came("/b.bin");
        }
        for _ in 0..4 {
            w.cycle().await;
        }

        any_move.assert_async().await;
        no_delete.assert_async().await;
        assert!(w.db.list_moves("root-1").unwrap().is_empty(), "{case}");
        for (rel, content, online) in [("/a.bin", two, !a_online), ("/b.bin", one, a_online)] {
            let row = w.db.get_file("root-1", rel).unwrap().unwrap_or_else(|| panic!("no row {rel}: {case}"));
            // A late `From` leaves it for the upload pass, which sends nothing
            // when the hash is the server's.
            assert!(matches!(row.sync_status, SyncStatus::Synced | SyncStatus::Pending), "{rel}: {case}");
            assert_eq!(row.server_hash.as_deref(), Some(row.content_hash.as_slice()), "{rel}: {case}");
            assert_eq!(row.content_hash, blake3::hash(content.as_bytes()).as_bytes(), "{rel}: {case}");
            assert_eq!(w.fs.is_dehydrated(&w.abs(rel)), online, "{rel}: {case}");
            assert_eq!(w.fs.placeholder_path(&w.abs(rel)).as_deref(), Some(rel), "{case}");
        }
        assert!(w.db.list_all_files("root-1").unwrap().iter().all(|r| !r.path.contains("swap")), "{case}");
    }
}

/// The stored path of a placeholder can be another file's by now. What is read
/// is the file, so its row decides; without one nothing is delivered.
#[tokio::test]
async fn a_stale_stored_path_never_delivers_another_files_content() {
    let w = World::new().await;
    w.online("/a.bin");
    w.online("/b.bin");
    // The files swapped and the rows followed; the placeholders did not.
    w.mv("/a.bin", "/tmp-name");
    w.mv("/b.bin", "/a.bin");
    w.mv("/tmp-name", "/b.bin");
    for (rel, version) in [("/a.bin", 5), ("/b.bin", 4)] {
        w.db.set_file_identity("root-1", rel, &w.fs.identity(&w.abs(rel)).unwrap()).unwrap();
        w.db.set_server_version("root-1", rel, version).unwrap();
    }
    assert_eq!(w.hydrate("/b.bin", "/a.bin"), Some(("/a.bin".into(), Some(5))));
    assert_eq!(w.hydrate("/a.bin", "/b.bin"), Some(("/b.bin".into(), Some(4))));

    // While the server still has to hear of a move, it has the file at the old path.
    w.journal("/a.bin", "/c.bin", false);
    assert_eq!(w.hydrate("/b.bin", "/c.bin"), Some(("/a.bin".into(), Some(5))));

    // A file no row knows, away from the path it names.
    w.db.set_file_identity("root-1", "/b.bin", b"another-identity-of-24-b").unwrap();
    assert_eq!(w.hydrate("/a.bin", "/b.bin"), None);
}

/// Swapped, noticed, and swapped back before the placeholders were re-pointed:
/// no file may get the path of the row another file has by then, or it would
/// open as that one once they swap again.
#[tokio::test]
async fn a_placeholder_is_not_given_the_path_of_another_files_row() {
    let mut w = World::new().await;
    w.online("/a.bin");
    w.online("/b.bin");
    let _moves = w.server.mock("PATCH", FILES).with_status(200).create_async().await;
    let swap = |w: &World| {
        w.mv("/a.bin", "/tmp-name");
        w.mv("/b.bin", "/a.bin");
        w.mv("/tmp-name", "/b.bin");
    };

    swap(&w);
    w.walk();
    swap(&w);
    w.cycle().await;
    swap(&w);
    w.cycle().await;

    for rel in ["/a.bin", "/b.bin"] {
        assert_eq!(w.fs.placeholder_path(&w.abs(rel)).as_deref(), Some(rel));
    }
    assert!(w.db.list_moves("root-1").unwrap().is_empty());
}

/// Seen on a device: a row without identity whose placeholder stores a
/// temporary name an application saved under. Nothing else was at stake.
#[tokio::test]
async fn a_placeholder_storing_a_temporary_name_is_the_file_of_its_row() {
    for dehydrated in [false, true] {
        let mut w = World::new().await;
        w.file_with("/a.bin", "content", dehydrated, false);
        w.fs.retarget_placeholder(&w.abs("/a.bin"), "/save-1234.part", true).unwrap();
        let no_delete = w.no_delete().await;
        let _moves = w.server.mock("PATCH", FILES).expect(0).create_async().await;

        for _ in 0..3 {
            w.walk();
            assert!(!w.cycle().await);
        }

        let row = w.db.get_file("root-1", "/a.bin").unwrap().unwrap();
        assert_eq!(row.sync_status, SyncStatus::Synced, "dehydrated {dehydrated}");
        assert_eq!(row.file_identity, Some(w.fs.identity(&w.abs("/a.bin")).unwrap()));

        if !dehydrated {
            std::fs::write(w.abs("/a.bin"), "edited since then").unwrap();
            w.came("/a.bin");
            let mut batch = w.db.list_pending_batch("root-1", 10).unwrap();
            moves::prepare_upload_batch(&w.db, &*w.fs, &w.root, &mut batch);
            assert_eq!(batch.iter().map(|r| (r.path.as_str(), r.server_version)).collect::<Vec<_>>(), [("/a.bin", 3)]);
        }
        no_delete.assert_async().await;
        _moves.assert_async().await;
    }
}

/// A row without identity, and the file at its path names a row that is gone
/// from there: whatever becomes of it, an unchanged disk comes to rest.
#[tokio::test]
async fn a_legacy_row_holding_another_rows_file_comes_to_rest() {
    for dehydrated in [false, true] {
        let mut w = World::new().await;
        w.file_with("/a.bin", "content a", true, false);
        w.file_with("/b.bin", "content bb", dehydrated, false);
        let _moves = w.server.mock("PATCH", FILES).with_status(200).create_async().await;
        let _deletes = w.server.mock("DELETE", mockito::Matcher::Any).with_status(204).create_async().await;
        std::fs::remove_file(w.abs("/a.bin")).unwrap();
        w.mv("/b.bin", "/a.bin");

        let state = |w: &World| {
            let mut rows: Vec<_> = w.db.list_all_files("root-1").unwrap().into_iter().map(|r| (r.path, r.sync_status)).collect();
            rows.sort_by(|a, b| a.0.cmp(&b.0));
            rows
        };
        for _ in 0..4 {
            w.walk();
            w.cycle().await;
        }
        let before = state(&w);
        w.walk();
        w.cycle().await;
        assert_eq!(state(&w), before, "dehydrated {dehydrated}");
        if !dehydrated {
            // The local bytes are not held back: they go over the row, and
            // then the row they came from is done with.
            let mut batch = w.db.list_pending_batch("root-1", 10).unwrap();
            moves::prepare_upload_batch(&w.db, &*w.fs, &w.root, &mut batch);
            assert_eq!(batch.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(), ["/a.bin"], "{before:?}");
            let hash = blake3::hash(b"content bb");
            w.db.set_synced_with_version("root-1", "/a.bin", hash.as_bytes(), 4).unwrap();
            for _ in 0..3 {
                w.walk();
                w.cycle().await;
            }
            assert_eq!(state(&w), [("/a.bin".to_string(), SyncStatus::Synced)]);
        }
    }
}

/// A file that replaced another keeps storing the path it came from. Freed up
/// by Explorer nothing tells the client, so what is read has to be found by the
/// file: the source may be gone from the server, or a new file may be there.
#[tokio::test]
async fn a_file_that_replaced_another_opens_as_itself() {
    for new_source in [false, true] {
        let w = World::new().await;
        // As after the replacement was uploaded: the row has the file's
        // identity, the placeholder the path it had before.
        w.hydrated("/b.bin");
        w.fs.placeholder(&w.abs("/b.bin"), "/a.bin", false);
        // One already online-only, as an earlier version left it.
        w.online("/c.bin");
        w.fs.placeholder(&w.abs("/c.bin"), "/a.bin", true);
        if new_source {
            w.hydrated("/a.bin");
        }
        for rel in ["/b.bin", "/c.bin"] {
            assert_eq!(w.hydrate("/a.bin", rel), Some((rel.into(), Some(3))), "new source {new_source}");
        }
    }
}

/// Real folders hold placeholders storing a name no row has.
#[tokio::test]
async fn a_stored_path_without_a_row_leads_to_the_row_of_the_file() {
    let w = World::new().await;
    w.file_with("/known.bin", "content known", true, true);
    w.file_with("/legacy.bin", "content legacy", true, false);
    for rel in ["/known.bin", "/legacy.bin"] {
        w.fs.placeholder(&w.abs(rel), "/x.save-1234.part", true);
        assert_eq!(w.hydrate("/x.save-1234.part", rel), Some((rel.into(), Some(3))));
    }
    // A file without identity storing the path of another file's row: that
    // row may be where it came from, or the stored path may be old.
    w.hydrated("/other.bin");
    assert_eq!(w.hydrate("/other.bin", "/legacy.bin"), None);
}

#[tokio::test]
async fn an_uploaded_or_freed_up_file_stores_its_rows_path() {
    let w = World::new().await;
    w.hydrated("/a.bin");
    w.hydrated("/b.bin");
    w.mv("/a.bin", "/b.bin");
    w.gone("/a.bin");
    w.came("/b.bin");
    w.cycle().await;
    assert_eq!(w.fs.placeholder_path(&w.abs("/b.bin")).as_deref(), Some("/b.bin"));

    // One an older version left, freed up from the context menu.
    w.hydrated("/d/c.bin");
    w.fs.placeholder(&w.abs("/d/c.bin"), "/old.bin", false);
    moves::repoint_synced(&w.db, &*w.fs, &w.abs("/d"));
    assert_eq!(w.fs.placeholder_path(&w.abs("/d/c.bin")).as_deref(), Some("/d/c.bin"));
}

#[tokio::test]
async fn a_walk_reads_the_identity_of_an_unchanged_file_once() {
    use std::sync::atomic::Ordering;
    let w = World::new().await;
    w.hydrated("/local.bin");
    w.online("/online.bin");
    w.fs.identity_reads.store(0, Ordering::Relaxed);
    w.walk();
    assert_eq!(w.fs.identity_reads.load(Ordering::Relaxed), 2);
    for rel in ["/local.bin", "/online.bin"] {
        let row = w.db.get_file("root-1", rel).unwrap().unwrap();
        assert_eq!(row.sync_status, SyncStatus::Synced, "{rel}");
    }
}

/// Another file of the same size and time at the path of a row without an
/// identity: the walk, which compares no more, must not take it for the row's.
#[tokio::test]
async fn a_row_taking_its_first_identity_checks_the_content_once() {
    let w = World::new().await;
    w.file_with("/a.bin", "content 1", false, false);
    let time = w.abs("/a.bin").metadata().unwrap().modified().unwrap();
    // Written beside it first: the two must not share an inode.
    std::fs::write(w.abs("/a.new"), "content 2").unwrap();
    std::fs::rename(w.abs("/a.new"), w.abs("/a.bin")).unwrap();
    std::fs::File::options().write(true).open(w.abs("/a.bin")).unwrap().set_modified(time).unwrap();
    w.fs.placeholder(&w.abs("/a.bin"), "/a.old", false);

    w.walk();
    let row = w.db.get_file("root-1", "/a.bin").unwrap().unwrap();
    assert_eq!(row.sync_status, SyncStatus::Pending);

    // Renamed before anything looked at it: the same, at the new path.
    w.file_with("/b.bin", "content 3", false, false);
    let time = w.abs("/b.bin").metadata().unwrap().modified().unwrap();
    std::fs::write(w.abs("/b.bin"), "content 4").unwrap();
    std::fs::File::options().write(true).open(w.abs("/b.bin")).unwrap().set_modified(time).unwrap();
    w.fs.placeholder(&w.abs("/b.bin"), "/b.bin", false);
    w.mv("/b.bin", "/c.bin");
    moves::apply_move(&w.db, &*w.fs, &w.root, "/b.bin", "/c.bin").unwrap();
    // Moved again, the row still knows its content is not the server's.
    w.mv("/c.bin", "/d.bin");
    moves::apply_move(&w.db, &*w.fs, &w.root, "/c.bin", "/d.bin").unwrap();
    let row = w.db.get_file("root-1", "/d.bin").unwrap().unwrap();
    assert_eq!(row.sync_status, SyncStatus::Pending);
}

/// A late rename of a row without an identity onto the path where another row's
/// online-only file stands by now: that file is not the row's.
#[tokio::test]
async fn a_row_without_identity_does_not_take_another_rows_online_only_file() {
    let w = World::new().await;
    w.file_with("/legacy.bin", "content legacy", false, false);
    w.online("/online.bin");
    let identity = w.fs.identity(&w.abs("/online.bin")).unwrap();
    std::fs::remove_file(w.abs("/legacy.bin")).unwrap();
    w.mv("/online.bin", "/new.bin");

    moves::apply_move(&w.db, &*w.fs, &w.root, "/legacy.bin", "/new.bin").unwrap();

    let row = w.db.get_file("root-1", "/new.bin").unwrap().unwrap();
    assert_eq!((row.sync_status, row.file_identity), (SyncStatus::Disappeared, None));
    let other = w.db.get_file("root-1", "/online.bin").unwrap().unwrap();
    assert_eq!(other.file_identity, Some(identity));
}

/// A stored name no row has is no reason to leave a row without its identity,
/// or with that of a file no longer there.
#[tokio::test]
async fn a_walk_records_the_identity_behind_a_temporary_stored_name() {
    let w = World::new().await;
    w.hydrated("/a.bin");
    std::fs::copy(w.abs("/a.bin"), w.abs("/a.tmp-copy")).unwrap();
    let time = w.abs("/a.bin").metadata().unwrap().modified().unwrap();
    std::fs::rename(w.abs("/a.tmp-copy"), w.abs("/a.bin")).unwrap();
    std::fs::File::options().write(true).open(w.abs("/a.bin")).unwrap().set_modified(time).unwrap();
    w.fs.placeholder(&w.abs("/a.bin"), "/a.bin.save-1234.part", false);

    w.walk();
    w.walk();

    let row = w.db.get_file("root-1", "/a.bin").unwrap().unwrap();
    assert_eq!(row.file_identity, Some(w.fs.identity(&w.abs("/a.bin")).unwrap()));
}

#[tokio::test]
async fn a_folder_takes_an_identity_unless_it_is_another_folders() {
    let w = World::new().await;
    for dir in ["/named", "/other", "/moved"] {
        w.folder(dir, false);
        w.db.set_server_file_id("root-1", dir, dir).unwrap();
    }
    // A stored name nothing has.
    w.fs.placeholder(&w.abs("/named"), "/named.old", false);
    // "/moved" now stands at "/other".
    std::fs::remove_dir(w.abs("/other")).unwrap();
    w.fs.placeholder(&w.abs("/moved"), "/moved", false);
    w.mv("/moved", "/other");
    w.walk();

    let identity = |rel: &str| w.db.get_file("root-1", rel).unwrap().and_then(|r| r.file_identity);
    assert_eq!(identity("/named"), Some(w.fs.identity(&w.abs("/named")).unwrap()));
    assert_eq!(identity("/other"), None);
}

/// Before the first start, "/b" (its placeholder storing a temporary name) was
/// renamed over "/a", whose row has no identity: the row does not take the file
/// another row knows.
#[tokio::test]
async fn a_row_without_identity_does_not_claim_a_file_another_row_knows() {
    let w = World::new().await;
    w.file_with("/a.bin", "content a", true, false);
    w.online("/b.bin");
    w.fs.placeholder(&w.abs("/b.bin"), "/b.bin.part", true);
    std::fs::remove_file(w.abs("/a.bin")).unwrap();
    w.mv("/b.bin", "/a.bin");

    moves::claim_online_only(&w.db, &*w.fs, &w.root).unwrap();

    assert_eq!(identity_of(&w, "/a.bin"), None);
}

/// "/b"'s file stands at "/d" and still stores "/b", which by now names another
/// row: that row does not take the file.
#[tokio::test]
async fn a_stored_path_gives_no_row_a_file_another_one_knows() {
    let w = World::new().await;
    w.online("/b.bin");
    w.online("/d.bin");
    w.file_with("/c.bin", "content c", false, false);
    // "/b" moved on to "/e", and the row of "/c" took its name.
    w.db.record_move("root-1", "/b.bin", "/e.bin", false, true).unwrap();
    w.db.record_move("root-1", "/c.bin", "/b.bin", false, true).unwrap();
    std::fs::remove_file(w.abs("/d.bin")).unwrap();
    w.mv("/b.bin", "/d.bin");

    moves::claim(&w.db, &*w.fs, &w.root, &w.abs("/d.bin"), "/d.bin").unwrap();

    assert_eq!(identity_of(&w, "/b.bin"), None);
}

/// Unseen by the watcher: "/e" renamed to "/f", "/d" to "/e", and a new file
/// under the name of one that left with "/f". The walk stages it before it
/// comes to "/f" and merges the folders: the file that moved must not count as
/// replaced by the new one, which would delete it on the server.
#[tokio::test]
async fn a_new_file_under_a_moved_ones_name_deletes_nothing_on_the_walk() {
    let w = World::new().await;
    for dir in ["/d", "/e"] {
        w.folder(dir, true);
    }
    w.online("/d/a.bin");
    w.online("/e/b.bin");
    w.mv("/e", "/f");
    w.mv("/d", "/e");
    std::fs::write(w.abs("/e/b.bin"), "new").unwrap();

    w.walk();

    assert_eq!(deletes_owed(&w), Vec::<String>::new());
    let row = w.db.get_file("root-1", "/f/b.bin").unwrap().unwrap();
    assert_eq!(row.content_hash, blake3::hash(b"content of /e/b.bin").as_bytes());
}

/// The occupant of a move's target whose own file still stands there has not
/// been replaced, even by an online-only look at that path.
#[tokio::test]
async fn a_folder_merge_never_deletes_a_file_standing_at_its_own_path() {
    let w = World::new().await;
    for dir in ["/e", "/f"] {
        w.folder(dir, true);
    }
    // A row under "/e" the server has, without a file anywhere, and "/f/b.bin"
    // in place.
    w.online("/e/b.bin");
    w.online("/f/b.bin");
    // Written beside it first: the two must not share an inode.
    std::fs::write(w.abs("/e/new"), "new").unwrap();
    std::fs::rename(w.abs("/e/new"), w.abs("/e/b.bin")).unwrap();

    moves::apply_move(&w.db, &*w.fs, &w.root, "/e", "/f").unwrap();

    assert_eq!(deletes_owed(&w), Vec::<String>::new());
    assert!(w.db.get_file("root-1", "/f/b.bin").unwrap().is_some());
}

/// "/a.bin" and "/b.bin", one of them online-only, swapped on disk, the rows
/// already following. Returns the world and the row of "/a.bin" as it was
/// before the swap.
async fn finished_swap(a_online: bool) -> (World, crate::db::LocalFile) {
    let w = World::new().await;
    w.file_with("/a.bin", "content a", a_online, true);
    w.file_with("/b.bin", "content bb", !a_online, true);
    let before = w.db.get_file("root-1", "/a.bin").unwrap().unwrap();
    w.mv("/a.bin", "/tmp-name");
    w.mv("/b.bin", "/a.bin");
    w.mv("/tmp-name", "/b.bin");
    for (from, to) in [("/a.bin", "/t.bin"), ("/b.bin", "/a.bin"), ("/t.bin", "/b.bin")] {
        w.db.record_move("root-1", from, to, false, false).unwrap();
    }
    (w, before)
}

fn assert_swap_stands(w: &World) {
    assert_eq!(w.db.list_moves("root-1").unwrap().len(), 0);
    for rel in ["/a.bin", "/b.bin"] {
        assert_eq!(identity_of(w, rel), Some(w.fs.identity(&w.abs(rel)).unwrap()), "{rel}");
    }
}

/// A thread that looked at "/a.bin" before the swap was recorded, or a watcher
/// event handled after it, still says "a to b". Nothing moves, nothing is
/// deleted.
#[tokio::test]
async fn an_outdated_move_after_a_finished_swap_changes_nothing() {
    for a_online in [true, false] {
        let (w, before) = finished_swap(a_online).await;

        assert!(!moves::move_row(&w.db, &*w.fs, &w.root, &before, "/b.bin").unwrap());
        assert_swap_stands(&w);
        assert!(!moves::apply_move(&w.db, &*w.fs, &w.root, "/a.bin", "/b.bin").unwrap());
        assert_swap_stands(&w);
        record_rename(&w.db, &*w.fs, &w.root, &w.abs("/a.bin"), &w.abs("/b.bin")).unwrap();
        assert_swap_stands(&w);
    }
}

/// The search by identity answers with where the file was a moment ago.
#[tokio::test]
async fn an_outdated_answer_of_the_search_moves_nothing() {
    for a_online in [true, false] {
        let (w, _) = finished_swap(a_online).await;
        w.db.mark_disappeared("root-1", "/a.bin").unwrap();
        let own = identity_of(&w, "/a.bin").unwrap();
        w.fs.stale.lock().unwrap().insert(own, w.abs("/b.bin"));

        moves::resolve_vacated(&w.db, &*w.fs, &w.root).unwrap();

        assert_swap_stands(&w);
    }
}

/// The same with the files inside folders that are then merged, and with a row
/// that claims the very file of the row it would replace.
#[tokio::test]
async fn an_outdated_copy_of_a_row_deletes_nothing_in_a_folder() {
    for a_online in [true, false] {
        let w = World::new().await;
        for dir in ["/d", "/f"] {
            w.folder(dir, true);
        }
        w.file_with("/d/a.bin", "content a", a_online, true);
        w.file_with("/f/a.bin", "content bb", !a_online, true);
        let before = w.db.get_file("root-1", "/d/a.bin").unwrap().unwrap();
        w.mv("/d/a.bin", "/tmp-name");
        w.mv("/f/a.bin", "/d/a.bin");
        w.mv("/tmp-name", "/f/a.bin");
        for (from, to) in [("/d/a.bin", "/t.bin"), ("/f/a.bin", "/d/a.bin"), ("/t.bin", "/f/a.bin")] {
            w.db.record_move("root-1", from, to, false, false).unwrap();
        }

        assert!(!moves::move_row(&w.db, &*w.fs, &w.root, &before, "/f/a.bin").unwrap());
        moves::apply_move(&w.db, &*w.fs, &w.root, "/d", "/f").unwrap();

        assert_eq!(deletes_owed(&w), Vec::<String>::new());
        for rel in ["/d/a.bin", "/f/a.bin"] {
            assert_eq!(identity_of(&w, rel), Some(w.fs.identity(&w.abs(rel)).unwrap()), "{rel}");
        }
    }
}

#[tokio::test]
async fn two_rows_meaning_one_file_delete_nothing() {
    let w = World::new().await;
    w.online("/a.bin");
    w.online("/b.bin");
    let own = w.fs.identity(&w.abs("/a.bin")).unwrap();
    w.db.set_file_identity("root-1", "/b.bin", &own).unwrap();
    std::fs::remove_file(w.abs("/b.bin")).unwrap();
    let row = w.db.get_file("root-1", "/a.bin").unwrap().unwrap();

    moves::move_row(&w.db, &*w.fs, &w.root, &row, "/b.bin").unwrap();

    assert_eq!(deletes_owed(&w), Vec::<String>::new());
}

/// A swap with one online-only file, noticed by the watcher, the walk, the
/// resolve step and the check before an upload all at once, many times over:
/// whoever comes late finds the rows moved and leaves them alone.
#[tokio::test]
async fn a_swap_noticed_by_several_tasks_at_once_deletes_nothing() {
    let w = World::new().await;
    let (db, fs, root): (&LocalDb, &FakeFs, &SyncRootEntry) = (&w.db, &w.fs, &w.root);
    for round in 0..150 {
        db.clear_for_test();
        db.upsert_sync_root("root-1", "R", &root.local_path, "srv-1", "on_demand", false, "owned").unwrap();
        let (a, b, t) = ("/a.bin", "/b.bin", "/t.bin");
        for rel in [a, b] {
            let _ = std::fs::remove_file(w.abs(rel));
        }
        w.file_with(a, "content a", round % 2 == 0, true);
        w.file_with(b, "content bb", round % 2 != 0, true);
        let ids = [a, b].map(|rel| fs.identity(&w.abs(rel)).unwrap());
        w.mv(a, t);
        w.mv(b, a);
        w.mv(t, b);
        let events = [(a, t), (b, a), (t, b)].map(|(from, to)| (w.abs(from), w.abs(to)));
        let paths = [a, b].map(|rel| (rel, w.abs(rel)));
        let start = std::sync::Barrier::new(4);

        std::thread::scope(|scope| {
            scope.spawn(|| {
                start.wait();
                for (from, to) in &events {
                    let _ = record_rename(db, fs, root, from, to);
                }
            });
            scope.spawn(|| {
                start.wait();
                reconcile_local_with(db, fs, root).unwrap();
            });
            scope.spawn(|| {
                start.wait();
                for (rel, _) in &paths {
                    let _ = db.mark_disappeared("root-1", rel);
                }
                moves::resolve_vacated(db, fs, root).unwrap();
            });
            scope.spawn(|| {
                start.wait();
                for (rel, abs) in &paths {
                    moves::settle_occupant(db, fs, root, abs, rel).unwrap();
                }
                let mut batch = db.list_pending_batch("root-1", 10).unwrap();
                moves::prepare_upload_batch(db, fs, root, &mut batch);
            });
        });

        assert_eq!(deletes_owed(&w), Vec::<String>::new(), "round {round}");
        // Both files keep a row, wherever the swap has got to.
        let known: Vec<_> = [a, b].iter().filter_map(|rel| identity_of(&w, rel)).collect();
        assert!(ids.iter().all(|id| known.contains(id)), "round {round}: {:?}", db.list_all_files("root-1").unwrap());
    }
}

fn identity_of(w: &World, rel: &str) -> Option<Vec<u8>> {
    w.db.get_file("root-1", rel).unwrap().and_then(|r| r.file_identity)
}

/// The first start after an update: plain files have rows without identity.
/// Unchanged size and mtime answer for them, without reading their content --
/// whether at their path or renamed since.
#[tokio::test]
async fn a_plain_file_takes_its_first_identity_without_being_read() {
    let w = World::new().await;
    w.file_with("/a.bin", "content 1", false, false);
    w.file_with("/b.bin", "content 2", false, false);
    // A hash the content does not have: reading it would show as `pending`.
    for rel in ["/a.bin", "/b.bin"] {
        let row = w.db.get_file("root-1", rel).unwrap().unwrap();
        w.db.upsert_file("root-1", rel, row.size, row.mtime, b"other", SyncStatus::Synced, Some(b"other")).unwrap();
    }
    w.mv("/b.bin", "/c.bin");
    moves::apply_move(&w.db, &*w.fs, &w.root, "/b.bin", "/c.bin").unwrap();
    w.walk();

    for rel in ["/a.bin", "/c.bin"] {
        assert_eq!(identity_of(&w, rel), Some(w.fs.identity(&w.abs(rel)).unwrap()));
    }
    assert_eq!(w.db.get_file("root-1", "/a.bin").unwrap().unwrap().sync_status, SyncStatus::Synced);
}

/// A folder whose placeholder stores a name no row has takes its identity on
/// the first walk. One storing the name of another folder that has no identity
/// yet waits until that one has its own.
#[tokio::test]
async fn a_walk_records_folders_whose_stored_path_is_stale() {
    let w = World::new().await;
    for dir in ["/outer", "/outer/gone", "/outer/reused", "/outer/new"] {
        w.folder(dir, false);
    }
    w.online("/outer/gone/a.bin");
    w.fs.placeholder(&w.abs("/outer/gone"), "/outer/before", false);
    w.fs.placeholder(&w.abs("/outer/reused"), "/outer/new", false);

    w.walk();
    assert_eq!(identity_of(&w, "/outer/gone"), Some(w.fs.identity(&w.abs("/outer/gone")).unwrap()));
    assert!(identity_of(&w, "/outer/new").is_some());

    w.walk();
    assert_eq!(identity_of(&w, "/outer/reused"), Some(w.fs.identity(&w.abs("/outer/reused")).unwrap()));
}

fn deletes_owed(w: &World) -> Vec<String> {
    w.db.list_moves("root-1").unwrap().into_iter().filter(|o| o.is_delete).map(|o| o.from_path).collect()
}

/// "/d" renamed to "/f", then a new file under the old name, staged before the
/// folder's own rename is handled: it is no part of the folder that moved.
#[tokio::test]
async fn a_new_folder_under_the_old_name_keeps_out_of_a_folder_rename() {
    let w = World::new().await;
    w.folder("/d", true);
    w.online("/d/a.bin");
    w.mv("/d", "/f");
    std::fs::create_dir_all(w.abs("/d")).unwrap();
    std::fs::write(w.abs("/d/a.bin"), "new").unwrap();
    w.came("/d/a.bin");

    moves::apply_move(&w.db, &*w.fs, &w.root, "/d", "/f").unwrap();

    assert_eq!(deletes_owed(&w), Vec::<String>::new());
    let row = w.db.get_file("root-1", "/f/a.bin").unwrap().unwrap();
    assert_eq!(row.content_hash, blake3::hash(b"content of /d/a.bin").as_bytes());
}

/// A file moved into the renamed folder under the name of one that left it: the
/// folder's rename must neither drop its row nor put the other one over it.
#[tokio::test]
async fn a_folder_rename_keeps_the_file_moved_into_it_since() {
    let w = World::new().await;
    w.folder("/d", true);
    w.online("/d/a.bin");
    w.online("/b.bin");
    let moved_in = w.fs.identity(&w.abs("/b.bin")).unwrap();
    let left = w.fs.identity(&w.abs("/d/a.bin")).unwrap();
    w.mv("/d", "/f");
    w.mv("/f/a.bin", "/c.bin");
    w.mv("/b.bin", "/f/a.bin");
    moves::apply_move(&w.db, &*w.fs, &w.root, "/b.bin", "/f/a.bin").unwrap();

    moves::apply_move(&w.db, &*w.fs, &w.root, "/d", "/f").unwrap();

    assert_eq!(deletes_owed(&w), Vec::<String>::new());
    let identity = |rel: &str| w.db.get_file("root-1", rel).unwrap().and_then(|r| r.file_identity);
    assert_eq!(identity("/f/a.bin"), Some(moved_in));
    assert!([identity("/d/a.bin"), identity("/c.bin")].contains(&Some(left)));
}

/// The old name has a new folder with a file the server has by now: the moved
/// folder's files go over one by one, and the folder row ends up as the new
/// folder's, not as missing for good.
#[tokio::test]
async fn a_renamed_folder_whose_name_is_used_again_comes_to_rest() {
    let w = World::new().await;
    w.folder("/d", true);
    w.online("/d/a.bin");
    w.mv("/d", "/f");
    std::fs::create_dir_all(w.abs("/d")).unwrap();
    w.hydrated("/d/new.bin");

    assert!(moves::apply_move(&w.db, &*w.fs, &w.root, "/d", "/f").unwrap());

    let row = w.db.get_file("root-1", "/d").unwrap().unwrap();
    assert_eq!(row.sync_status, SyncStatus::Synced);
    assert_eq!(row.file_identity, Some(w.fs.identity(&w.abs("/d")).unwrap()));
    assert!(w.db.get_file("root-1", "/f/a.bin").unwrap().is_some());
    assert!(w.db.get_file("root-1", "/d/new.bin").unwrap().is_some());
    assert_eq!(deletes_owed(&w), Vec::<String>::new());
}

/// An older server answers a stat with a tombstone lying beside the live file:
/// a move refused over the version goes again with the one the refusal names.
#[tokio::test]
async fn a_move_refused_over_the_version_is_not_stuck_behind_a_tombstone() {
    let mut w = World::new().await;
    w.online("/a.bin");
    let refused = w.server.mock("PATCH", FILES).match_header("if-match", "3")
        .with_status(409).with_body(r#"{"server_version":5}"#).create_async().await;
    let taken = w.server.mock("PATCH", FILES).match_header("if-match", "5")
        .with_status(200).expect(1).create_async().await;
    let _stat = w.server.mock("POST", "/api/v1/sync-roots/srv-1/files/stat")
        .with_header("content-type", "application/json")
        .with_body(serde_json::json!({ "results": [
            {"path": "/a.bin", "found": true, "is_deleted": true, "server_version": 1},
            {"path": "/b.bin", "found": false},
        ]}).to_string())
        .create_async().await;
    let _list = w.lists("/a.bin", "content of /a.bin").await;
    w.mv("/a.bin", "/b.bin");
    moves::apply_move(&w.db, &*w.fs, &w.root, "/a.bin", "/b.bin").unwrap();

    w.cycle().await;

    refused.assert_async().await;
    taken.assert_async().await;
    assert!(!moves::has_remote_work(&w.db, "root-1"));
}

/// The version the refusal names belongs to whatever is at the source now. When
/// that is not the row's file, nothing is sent with it; after a few refusals the
/// rename is taken back, and the pull goes on.
#[tokio::test]
async fn a_move_refused_for_ever_is_given_up_and_undone() {
    let mut w = World::new().await;
    w.online("/a.bin");
    let _refused = w.server.mock("PATCH", FILES).match_header("if-match", "3")
        .with_status(409).with_body(r#"{"server_version":5}"#).expect(5).create_async().await;
    let resent = w.server.mock("PATCH", FILES).match_header("if-match", "5").expect(0).create_async().await;
    let _stat = w.tombstone_stat("/a.bin", "/b.bin").await;
    let _list = w.lists("/a.bin", "someone else's").await;
    w.mv("/a.bin", "/b.bin");
    moves::apply_move(&w.db, &*w.fs, &w.root, "/a.bin", "/b.bin").unwrap();

    for _ in 0..4 {
        w.cycle().await;
        assert!(moves::has_remote_work(&w.db, "root-1"));
    }
    w.cycle().await;

    resent.assert_async().await;
    assert!(!moves::has_remote_work(&w.db, "root-1"));
    assert!(w.abs("/a.bin").is_file() && !w.abs("/b.bin").exists());
    assert!(w.db.get_file("root-1", "/a.bin").unwrap().is_some());
    assert!(w.db.get_file("root-1", "/b.bin").unwrap().is_none());
}

/// The entry given up was a stop on the way: the next one starts where the
/// server still has the file.
#[tokio::test]
async fn a_given_up_stop_is_skipped_by_the_move_that_follows() {
    let mut w = World::new().await;
    w.online("/a.bin");
    let _refused = w.server.mock("PATCH", FILES)
        .match_body(mockito::Matcher::PartialJson(serde_json::json!({"to": "/b.bin"})))
        .with_status(409).with_body(r#"{"server_version":5}"#).create_async().await;
    let onwards = w.server.mock("PATCH", FILES)
        .match_body(mockito::Matcher::PartialJson(serde_json::json!({"from": "/a.bin", "to": "/c.bin"})))
        .with_status(200).expect(1).create_async().await;
    let _stat = w.tombstone_stat("/a.bin", "/b.bin").await;
    let _list = w.lists("/a.bin", "someone else's").await;
    for (from, to) in [("/a.bin", "/b.bin"), ("/b.bin", "/c.bin")] {
        w.mv(from, to);
        moves::apply_move(&w.db, &*w.fs, &w.root, from, to).unwrap();
    }

    for _ in 0..5 {
        w.cycle().await;
    }

    onwards.assert_async().await;
    assert!(!moves::has_remote_work(&w.db, "root-1"));
    assert!(w.abs("/c.bin").is_file());
}

/// Rows of an older version have no identity. Online-only files swapped while
/// the client was not running are claimed by the rows they name before anything
/// else happens; then they are moves like any other.
#[tokio::test]
async fn online_only_files_swapped_before_the_first_start_are_told_apart() {
    let w = World::new().await;
    w.file_with("/a.bin", "content a", true, false);
    w.file_with("/b.bin", "content bb", true, false);
    let (a, b) = (w.fs.identity(&w.abs("/a.bin")).unwrap(), w.fs.identity(&w.abs("/b.bin")).unwrap());
    w.mv("/a.bin", "/tmp-name");
    w.mv("/b.bin", "/a.bin");
    w.mv("/tmp-name", "/b.bin");

    moves::claim_online_only(&w.db, &*w.fs, &w.root).unwrap();

    let identity = |rel: &str| w.db.get_file("root-1", rel).unwrap().and_then(|r| r.file_identity);
    assert_eq!(identity("/a.bin"), Some(a));
    assert_eq!(identity("/b.bin"), Some(b));
}

/// A file that replaced another before stores the path it came from. It is
/// what the row where it stands says, and no claim on the row it names.
#[tokio::test]
async fn a_replaced_files_stored_path_claims_no_other_row() {
    let w = World::new().await;
    w.file_with("/a.bin", "content a", false, false);
    w.file_with("/b.bin", "content bbbb", true, false);
    w.fs.placeholder(&w.abs("/b.bin"), "/a.bin", true);

    moves::claim_online_only(&w.db, &*w.fs, &w.root).unwrap();

    let identity = |rel: &str| w.db.get_file("root-1", rel).unwrap().and_then(|r| r.file_identity);
    assert_eq!(identity("/a.bin"), None);
}

// ── the safety net before a DELETE ───────────────────────────────────────────

/// What Windows is told to download for the file now at `rel`.
fn opens(w: &World, rel: &str) -> Option<String> {
    let path = w.abs(rel);
    let identity = w.fs.identity(&path).unwrap();
    let file_id = identity.get(8..16).map_or(0, |b| i64::from_le_bytes(b.try_into().unwrap()));
    let blob = w.fs.placeholder_path(&path).unwrap_or_default();
    moves::hydration_target(&w.db, "srv-1", &blob, &path.to_string_lossy(), file_id).map(|(p, _)| p)
}

/// The row is dropped as replaced although its online-only file is right there.
fn replaced_wrongly(w: &World, rel: &str) {
    assert!(w.db.record_replaced("root-1", rel, 3, true, || Ok(true)).unwrap());
}

#[tokio::test]
async fn a_wrongly_recorded_replacement_of_an_online_file_is_not_sent() {
    for outdated_answer in [false, true] {
        let mut w = World::new().await;
        w.online("/a.bin");
        let own = identity_of(&w, "/a.bin").unwrap();
        replaced_wrongly(&w, "/a.bin");
        if outdated_answer {
            w.fs.stale.lock().unwrap().insert(own.clone(), w.abs("/gone.bin"));
        }
        let delete = w.no_delete().await;

        w.cycle().await;

        delete.assert_async().await;
        let row = w.db.get_file("root-1", "/a.bin").unwrap().unwrap();
        assert_eq!((row.sync_status, row.server_version), (SyncStatus::Synced, 3));
        assert_eq!(row.file_identity, Some(own));
        assert!(w.db.list_moves("root-1").unwrap().is_empty());
        assert_eq!(opens(&w, "/a.bin").as_deref(), Some("/a.bin"));
    }
}

/// The same with the file renamed, and another one moved to its old name: the
/// server's copy makes room first and then follows the file.
#[tokio::test]
async fn a_spared_file_gives_way_on_the_server_and_follows_its_file() {
    let mut w = World::new().await;
    w.online("/a.bin");
    w.online("/c.bin");
    w.mv("/a.bin", "/b.bin");
    w.mv("/c.bin", "/a.bin");
    replaced_wrongly(&w, "/a.bin");
    w.db.record_move("root-1", "/c.bin", "/a.bin", false, true).unwrap();
    let delete = w.no_delete().await;
    let aside = w.move_mock("/a.bin", "/a (2).bin", 200).await;
    let other = w.move_mock("/c.bin", "/a.bin", 200).await;
    let follow = w.move_mock("/a (2).bin", "/b.bin", 200).await;

    for _ in 0..3 {
        w.cycle().await;
    }

    delete.assert_async().await;
    for mock in [aside, other, follow] {
        mock.assert_async().await;
    }
    assert!(w.db.list_moves("root-1").unwrap().is_empty());
    for rel in ["/a.bin", "/b.bin"] {
        let row = w.db.get_file("root-1", rel).unwrap().unwrap();
        assert_eq!(row.sync_status, SyncStatus::Synced, "{rel}");
        assert_eq!(row.file_identity, Some(w.fs.identity(&w.abs(rel)).unwrap()), "{rel}");
    }
    assert_eq!(opens(&w, "/b.bin").as_deref(), Some("/b.bin"));
    assert_eq!(opens(&w, "/a.bin").as_deref(), Some("/a.bin"));
}

/// Two rows mean the same online-only file and one goes as replaced: nothing is
/// deleted, the file opens as the row that was to go, and what the server has
/// for the other one is fetched again.
#[tokio::test]
async fn deleting_one_of_two_rows_meaning_one_file_is_not_sent() {
    let mut w = World::new().await;
    w.online("/a.bin");
    w.online("/b.bin");
    let own = identity_of(&w, "/a.bin").unwrap();
    std::fs::remove_file(w.abs("/b.bin")).unwrap();
    w.mv("/a.bin", "/b.bin");
    w.db.set_file_identity("root-1", "/b.bin", &own).unwrap();
    replaced_wrongly(&w, "/a.bin");
    let delete = w.no_delete().await;
    let follow = w.move_mock("/a.bin", "/b.bin", 200).await;

    for _ in 0..3 {
        w.cycle().await;
    }

    delete.assert_async().await;
    follow.assert_async().await;
    assert_eq!(identity_of(&w, "/b.bin"), Some(own));
    assert_eq!(opens(&w, "/b.bin").as_deref(), Some("/b.bin"));
    let again = w.db.list_all_failed_server_changes().unwrap();
    assert_eq!(again.len(), 1, "{again:?}");
}

// ── a folder renamed and its old name taken again, by events alone ───────────

/// "/alt" with two local files is renamed to "/alt-weg" and a new "/alt" with a
/// new "d0.txt" made at once. Windows reports a removal and new entries, never
/// the pair; no walk runs. `pause`: the rename is handled before the new folder
/// exists. `file_first`: the new file is handled before the renamed folder.
/// `rows`: whether the old folder has a row of its own.
async fn renamed_and_reused(pause: bool, file_first: bool, d0_online: bool, rows: bool) {
    let case = format!("pause {pause}, file first {file_first}, online {d0_online}, folder row {rows}");
    let mut w = World::new().await;
    if rows {
        w.folder("/alt", true);
    }
    w.file_with("/alt/d0.txt", "old d0", d0_online, true);
    w.file_with("/alt/d1.txt", "old d1", false, true);
    let ids = ["/alt/d0.txt", "/alt/d1.txt"].map(|rel| identity_of(&w, rel).unwrap());
    let sent = w.server.mock("PATCH", FILES).with_status(200).expect_at_least(1).create_async().await;
    let delete = w.no_delete().await;

    w.mv("/alt", "/alt-weg");
    if pause {
        w.gone("/alt");
        w.came("/alt-weg");
    }
    std::fs::create_dir(w.abs("/alt")).unwrap();
    std::fs::write(w.abs("/alt/d0.txt"), "new d0, longer").unwrap();
    if !pause {
        w.gone("/alt");
        if file_first {
            w.came("/alt/d0.txt");
        }
        w.came("/alt-weg");
    }
    w.came("/alt");
    w.came("/alt/d0.txt");
    for _ in 0..3 {
        moves::resolve_vacated(&w.db, &*w.fs, &w.root).unwrap();
        moves::execute_moves(&w.db, &w.api, &(w.fs.clone() as Arc<dyn LocalFs>), &w.root).await.unwrap();
    }

    sent.assert_async().await;
    delete.assert_async().await;
    assert!(w.db.list_moves("root-1").unwrap().is_empty(), "{case}");
    let all = w.db.list_all_files("root-1").unwrap();
    for (rel, id) in ["/alt-weg/d0.txt", "/alt-weg/d1.txt"].iter().zip(ids) {
        let row = w.db.get_file("root-1", rel).unwrap().unwrap_or_else(|| panic!("{case}: {all:?}"));
        assert_eq!(row.file_identity, Some(id), "{case}: {rel}");
        assert!(row.server_version >= 0, "{case}: {rel}");
    }
    // The new file is a new one to the server: it writes over nothing.
    let new = w.db.get_file("root-1", "/alt/d0.txt").unwrap().unwrap_or_else(|| panic!("{case}: {all:?}"));
    assert_eq!((new.sync_status, new.server_version), (SyncStatus::Pending, -1), "{case}");
    assert!(w.db.get_file("root-1", "/alt/d1.txt").unwrap().is_none(), "{case}: {all:?}");
}

#[tokio::test]
async fn a_renamed_folder_whose_name_is_taken_again_is_followed_by_events_alone() {
    for rows in [true, false] {
        for d0_online in [false, true] {
            renamed_and_reused(true, false, d0_online, rows).await;
            renamed_and_reused(false, false, d0_online, rows).await;
            renamed_and_reused(false, true, d0_online, rows).await;
        }
    }
}

// ── "free up space" ──────────────────────────────────────────────────────────

#[tokio::test]
async fn only_what_the_server_has_is_freed_up() {
    let w = World::new().await;
    w.folder("/d", true);
    w.hydrated("/d/synced.bin");
    w.hydrated("/d/edited.bin");
    w.hydrated("/d/queued.bin");
    w.hydrated("/d/replaced.bin");
    std::fs::write(w.abs("/d/edited.bin"), "edited since, longer").unwrap();
    w.db.set_status("root-1", "/d/queued.bin", SyncStatus::Pending).unwrap();
    std::fs::write(w.abs("/d/other"), "content of /d/replaced.bin").unwrap();
    std::fs::rename(w.abs("/d/other"), w.abs("/d/replaced.bin")).unwrap();
    std::fs::write(w.abs("/d/unknown.bin"), "no row").unwrap();
    w.folder("/e", true);
    w.hydrated("/e/synced.bin");

    let free = |path: &str| {
        let mut freed = Vec::new();
        w.fs.freed.lock().unwrap().clear();
        let kept = moves::free_up_with(&w.db, &*w.fs, &w.abs(path), |at, is_dir| {
            if is_dir {
                let rel = at.strip_prefix(&w.root.local_path).unwrap().to_string_lossy().replace('\\', "/");
                freed.push(format!("/{rel}"));
            }
            Ok(())
        });
        let dropped = w.fs.freed.lock().unwrap().clone();
        for rel in ["/d/synced.bin", "/e/synced.bin"] {
            if dropped.contains(&w.fs.identity(&w.abs(rel)).unwrap()) {
                freed.push(rel.to_string());
            }
        }
        freed.sort();
        (freed, kept.unsynced)
    };
    // The folder holding what stayed is not unpinned as a whole.
    assert_eq!(free("/d"), (vec!["/d/synced.bin".into()], 4));
    assert_eq!(free("/e"), (vec!["/e".into(), "/e/synced.bin".into()], 0));

    // Nothing while a row is still looking for its file, which was fetched
    // again meanwhile.
    w.fs.dehydrated.lock().unwrap().remove(&w.fs.identity(&w.abs("/e/synced.bin")).unwrap());
    w.db.mark_disappeared("root-1", "/d/synced.bin").unwrap();
    assert_eq!(free("/e"), (vec![], 1));
}

// ── this client's own folder moves coming back through the feed ──────────────

/// "/d" renamed to "/f" and back, both on the server. The page reporting it is
/// taken twice, as one cut short is: neither time may the folder move, or the
/// tombstones of "/f" would later remove it with everything in it.
#[tokio::test]
async fn a_page_taken_again_does_not_replay_our_own_folder_moves() {
    let w = World::new().await;
    w.folder("/d", true);
    w.online("/d/a.bin");
    for (from, to) in [("/d", "/f"), ("/f", "/d")] {
        w.mv(from, to);
        assert!(w.db.record_move("root-1", from, to, true, true).unwrap());
        let op = w.db.list_moves("root-1").unwrap().pop().unwrap();
        w.db.finish_move(op.id).unwrap();
        w.db.delete_move(op.id).unwrap();
    }
    let events = [("/d", "/f", 1), ("/f", "/d", 2)].map(|(old, new, seq)| crate::api::PrefixMoveEvent {
        old_prefix: old.into(), new_prefix: new.into(), seq,
    });
    let matcher = crate::sync::ignore::IgnoreMatcher::from_patterns("");
    let mirror = |old: &str, new: &str| {
        mirror_server_rename(&w.db, &*w.fs, &w.root, &matcher, (old, new), 0, true, true, |_| {})
    };

    // Cut short after the first event, then the whole page again.
    assert_eq!(mirror("/d", "/f"), None);
    assert_eq!(mirror("/d", "/f"), None);
    assert_eq!(mirror("/f", "/d"), None);
    assert!(w.abs("/d/a.bin").exists());
    assert!(w.db.get_file("root-1", "/d/a.bin").unwrap().is_some());

    // Past it, someone else's rename of the same name is applied.
    settle_move_echoes(&w.db, "root-1", &events);
    assert!(mirror("/d", "/f").is_some());
    assert!(w.abs("/f/a.bin").exists());
}

#[tokio::test]
async fn only_the_first_event_of_a_pair_is_taken_for_our_own_move() {
    let w = World::new().await;
    w.folder("/d", true);
    w.online("/d/a.bin");
    w.mv("/d", "/f");
    assert!(w.db.record_move("root-1", "/d", "/f", true, true).unwrap());
    let op = w.db.list_moves("root-1").unwrap().pop().unwrap();
    w.db.finish_move(op.id).unwrap();
    w.db.delete_move(op.id).unwrap();
    // Ours, then someone else's: back, and to the same name again.
    let events = [("/d", "/f", 1), ("/f", "/d", 2), ("/d", "/f", 3)].map(|(old, new, seq)| {
        crate::api::PrefixMoveEvent { old_prefix: old.into(), new_prefix: new.into(), seq }
    });
    let matcher = crate::sync::ignore::IgnoreMatcher::from_patterns("");
    let plan = merge_prefix_moves(RenamePlan::default(), &events);

    let applied: Vec<bool> = plan.renames.iter().enumerate()
        .map(|(i, (old, new))| {
            let earlier = earlier_in_page(&plan.renames, i);
            mirror_server_rename(&w.db, &*w.fs, &w.root, &matcher, (old, new), earlier, true, true, |_| {}).is_some()
        })
        .collect();

    assert_eq!(applied, [false, true, true]);
    assert!(w.abs("/f/a.bin").exists() && !w.abs("/d").exists());
    assert!(w.db.get_file("root-1", "/f/a.bin").unwrap().is_some());
}

/// The watcher records `from` -> `to` while the answer to a request is pending.
async fn renamed_while_asked(w: &mut World, move_of: (&str, &str), (from, to): (&str, &str), is_dir: bool) -> Mock {
    let (db, src, dst) = (w.db.clone(), w.abs(from), w.abs(to));
    let (from, to) = (from.to_string(), to.to_string());
    w.server
        .mock("PATCH", FILES)
        .match_body(Matcher::Json(serde_json::json!({"op": "move", "from": move_of.0, "to": move_of.1})))
        .with_body_from_request(move |_| {
            std::fs::create_dir_all(dst.parent().unwrap()).unwrap();
            std::fs::rename(&src, &dst).unwrap();
            assert!(db.record_move("root-1", &from, &to, is_dir, true).unwrap());
            Vec::new()
        })
        .expect(1)
        .create_async()
        .await
}

#[tokio::test]
async fn a_folder_renamed_back_while_its_move_is_in_flight_keeps_the_versions() {
    let mut w = World::new().await;
    w.folder("/d", true);
    w.hydrated("/d/a.bin");
    let there = renamed_while_asked(&mut w, ("/d", "/f"), ("/f", "/d"), true).await;
    let back = w.move_mock("/f", "/d", 200).await;

    w.mv("/d", "/f");
    w.gone("/d");
    w.cycle().await;

    there.assert_async().await;
    back.assert_async().await;
    // Raised once by each of the two moves.
    assert_eq!(w.db.get_file("root-1", "/d/a.bin").unwrap().unwrap().server_version, 5);
}

#[tokio::test]
async fn a_file_leaving_a_folder_while_its_move_is_in_flight_keeps_its_version() {
    let mut w = World::new().await;
    w.folder("/d", true);
    w.hydrated("/d/a.bin");
    let folder = renamed_while_asked(&mut w, ("/d", "/f"), ("/f/a.bin", "/x.bin"), false).await;
    // The second move asks with the version the first one left.
    let out = w.server.mock("PATCH", FILES)
        .match_body(Matcher::Json(serde_json::json!({"op": "move", "from": "/f/a.bin", "to": "/x.bin"})))
        .match_header("if-match", "4")
        .expect(1)
        .create_async()
        .await;

    w.mv("/d", "/f");
    w.gone("/d");
    w.cycle().await;

    folder.assert_async().await;
    out.assert_async().await;
    assert_eq!(w.db.get_file("root-1", "/x.bin").unwrap().unwrap().server_version, 5);
}

#[tokio::test]
async fn a_file_put_at_the_old_place_meanwhile_is_not_renamed_for_an_occupied_name() {
    let mut w = World::new().await;
    w.hydrated("/a.bin");
    let (moved, away) = (w.abs("/b.bin"), w.abs("/c.bin"));
    let conflict = w.server.mock("PATCH", FILES)
        .match_body(Matcher::Json(serde_json::json!({"op": "move", "from": "/a.bin", "to": "/b.bin"})))
        .with_status(409)
        .with_body_from_request(move |_| {
            // Not reported yet.
            std::fs::rename(&moved, &away).unwrap();
            std::fs::write(&moved, "another file").unwrap();
            br#"{"server_version":3}"#.to_vec()
        })
        .create_async().await;
    let _stat = w.stat_mock(&["/a.bin", "/b.bin"], &[("/b.bin", "theirs")]).await;
    let _list = w.lists("/b.bin", "theirs").await;
    let _free = w.stat_mock(&["/b (2).bin"], &[]).await;
    let onwards = w.move_mock("/a.bin", "/b (2).bin", 200).await;

    w.mv("/a.bin", "/b.bin");
    w.gone("/a.bin");
    w.cycle().await;

    conflict.assert_async().await;
    onwards.assert_async().await;
    assert_eq!(std::fs::read(w.abs("/b.bin")).unwrap(), b"another file");
    assert!(!w.abs("/b (2).bin").exists());
}

fn sent_for(w: &World, path: &str) -> moves::InFlight {
    moves::in_flight(&w.db, "root-1", path, w.fs.identity(&w.abs(path)).ok())
}

#[tokio::test]
async fn an_upload_answer_follows_a_rename_recorded_meanwhile() {
    let w = World::new().await;
    w.hydrated("/a.bin");
    w.hydrated("/b.bin");
    let sent = sent_for(&w, "/a.bin");
    // Swapped while the upload of /a.bin was on its way.
    for (from, to) in [("/a.bin", "/t.bin"), ("/b.bin", "/a.bin"), ("/t.bin", "/b.bin")] {
        w.mv(from, to);
        assert!(w.db.record_move("root-1", from, to, false, true).unwrap());
    }
    let other = w.db.get_file("root-1", "/a.bin").unwrap().unwrap();

    let recorded = moves::record_upload(&w.db, "root-1", "/a.bin", &sent, b"sent", 4).unwrap().unwrap();

    assert_eq!(recorded.path, "/b.bin");
    assert_eq!(w.db.get_file("root-1", "/b.bin").unwrap().unwrap().server_version, 4);
    let untouched = w.db.get_file("root-1", "/a.bin").unwrap().unwrap();
    assert_eq!((untouched.server_version, untouched.server_hash), (other.server_version, other.server_hash));
}

#[tokio::test]
async fn an_edit_staged_while_an_upload_is_on_its_way_stays_to_be_sent() {
    let w = World::new().await;
    w.hydrated("/a.bin");
    let sent = sent_for(&w, "/a.bin");
    std::fs::write(w.abs("/a.bin"), "a newer edit").unwrap();
    w.came("/a.bin");

    let recorded = moves::record_upload(&w.db, "root-1", "/a.bin", &sent, b"sent", 4).unwrap().unwrap();

    assert!(!recorded.clean);
    let row = w.db.get_file("root-1", "/a.bin").unwrap().unwrap();
    assert_eq!((row.sync_status, row.server_version), (SyncStatus::Pending, 4));
}

#[tokio::test]
async fn a_delete_answer_spares_the_file_moved_to_that_path_meanwhile() {
    let w = World::new().await;
    w.hydrated("/a.bin");
    w.hydrated("/b.bin");
    let sent = sent_for(&w, "/a.bin");
    std::fs::remove_file(w.abs("/a.bin")).unwrap();
    w.db.delete_file_record("root-1", "/a.bin").unwrap();
    w.mv("/b.bin", "/a.bin");
    assert!(w.db.record_move("root-1", "/b.bin", "/a.bin", false, true).unwrap());

    moves::forget_deleted(&w.db, &w.root, "/a.bin", &sent).unwrap();

    assert!(w.db.get_file("root-1", "/a.bin").unwrap().is_some());
    // A row without a file goes, whatever its status.
    w.db.upsert_file("root-1", "/gone.bin", 1, 1, b"h", SyncStatus::Pending, None).unwrap();
    moves::forget_deleted(&w.db, &w.root, "/gone.bin", &sent).unwrap();
    assert!(w.db.get_file("root-1", "/gone.bin").unwrap().is_none());
}

#[tokio::test]
async fn a_lost_version_is_taken_over_only_for_the_same_file_and_content() {
    let w = World::new().await;
    w.online("/a.bin");
    w.db.set_server_file_id("root-1", "/a.bin", "id-a").unwrap();
    let hash = hex::encode(w.db.get_file("root-1", "/a.bin").unwrap().unwrap().server_hash.unwrap());
    let answer = |id: &str, hash: &str| serde_json::from_value::<crate::api::FileStatEntry>(serde_json::json!({
        "path": "/a.bin", "found": true, "id": id, "content_hash": hash, "server_version": 7,
    })).unwrap();
    let version = || w.db.get_file("root-1", "/a.bin").unwrap().unwrap().server_version;

    assert!(!moves::heal_version(&w.db, "srv-1", "/a.bin", &answer("id-b", &hash)));
    assert!(!moves::heal_version(&w.db, "srv-1", "/a.bin", &answer("id-a", "00")));
    assert_eq!(version(), 3);
    assert!(moves::heal_version(&w.db, "srv-1", "/a.bin", &answer("id-a", &hash)));
    assert_eq!(version(), 7);
}

#[tokio::test]
async fn free_up_marks_a_file_in_sync_again_before_dropping_its_bytes() {
    let w = World::new().await;
    w.hydrated("/a.bin");
    let id = w.fs.identity(&w.abs("/a.bin")).unwrap();
    // As after a rename there and back: Windows has cleared the mark.
    w.fs.marked.lock().unwrap().insert(id.clone(), false);

    let kept = moves::free_up_with(&w.db, &*w.fs, Path::new(&w.root.local_path), |_, _| Ok(()));

    assert_eq!((kept.unsynced, kept.failed), (0, 0));
    assert_eq!(w.fs.marked.lock().unwrap().get(&id), Some(&true));
    assert!(w.fs.dehydrated.lock().unwrap().contains(&id));
}

#[tokio::test]
async fn an_own_folder_move_coming_back_makes_up_for_a_lost_version() {
    let mut w = World::new().await;
    w.folder("/f", true);
    w.online("/f/a.bin");
    w.db.set_server_file_id("root-1", "/f/a.bin", "id-a").unwrap();
    let hash = hex::encode(w.db.get_file("root-1", "/f/a.bin").unwrap().unwrap().server_hash.unwrap());
    let _stat = w.server.mock("POST", "/api/v1/sync-roots/srv-1/files/stat")
        .with_header("content-type", "application/json")
        .with_body(serde_json::json!({ "results": [
            {"path": "/f/a.bin", "found": true, "id": "id-a", "content_hash": hash, "server_version": 4},
        ]}).to_string())
        .create_async().await;

    moves::heal_moved_versions(&w.db, &w.api, &w.root, &["/f"]).await.unwrap();

    assert_eq!(w.db.get_file("root-1", "/f/a.bin").unwrap().unwrap().server_version, 4);
}

#[tokio::test]
async fn the_folder_moves_of_one_page_are_checked_in_shared_requests() {
    let mut w = World::new().await;
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    for d in 0..153 {
        let dir = format!("/d{d}");
        w.folder(&dir, true);
        for f in 0..4 {
            let path = format!("{dir}/f{f}.bin");
            w.online(&path);
            w.db.set_server_file_id("root-1", &path, &path).unwrap();
            files.push(path);
        }
        dirs.push(dir);
    }
    // Every file has a newer version on the server, under its own id and hash.
    let hashes: std::collections::HashMap<String, String> = files.iter()
        .map(|p| {
            let row = w.db.get_file("root-1", p).unwrap().unwrap();
            (p.clone(), hex::encode(row.server_hash.unwrap()))
        })
        .collect();
    let stat = w.server.mock("POST", "/api/v1/sync-roots/srv-1/files/stat")
        .with_header("content-type", "application/json")
        .with_body_from_request(move |request| {
            let body: serde_json::Value = serde_json::from_slice(request.body().unwrap()).unwrap();
            let results: Vec<_> = body["paths"].as_array().unwrap().iter()
                .map(|p| {
                    let path = p.as_str().unwrap();
                    serde_json::json!({
                        "path": path, "found": true, "id": path,
                        "content_hash": hashes[path], "server_version": 4,
                    })
                })
                .collect();
            serde_json::json!({ "results": results }).to_string().into_bytes()
        })
        // 612 files in blocks of 500.
        .expect(2)
        .create_async().await;

    // A folder named twice is asked about once.
    let dirs: Vec<&str> = dirs.iter().map(String::as_str).chain(["/d0"]).collect();
    moves::heal_moved_versions(&w.db, &w.api, &w.root, &dirs).await.unwrap();

    stat.assert_async().await;
    for path in &files {
        assert_eq!(w.db.get_file("root-1", path).unwrap().unwrap().server_version, 4, "{path}");
    }
}

#[tokio::test]
async fn a_delete_staged_during_an_upload_does_not_hide_what_the_server_now_has() {
    let w = World::new().await;
    w.hydrated("/a.bin");
    let sent = sent_for(&w, "/a.bin");
    w.db.mark_pending_delete("root-1", "/a.bin").unwrap();

    let recorded = moves::record_upload(&w.db, "root-1", "/a.bin", &sent, b"sent", 4).unwrap().unwrap();

    assert!(!recorded.clean);
    let row = w.db.get_file("root-1", "/a.bin").unwrap().unwrap();
    assert_eq!((row.sync_status, row.server_version), (SyncStatus::PendingDelete, 4));
    assert_eq!(row.server_hash.as_deref(), Some(&b"sent"[..]));
}

#[tokio::test]
async fn an_upload_answer_passes_by_a_file_moved_onto_the_path_meanwhile() {
    let w = World::new().await;
    w.hydrated("/a.bin");
    w.hydrated("/b.bin");
    let sent = sent_for(&w, "/a.bin");
    w.mv("/b.bin", "/a.bin");
    assert!(w.db.record_move("root-1", "/b.bin", "/a.bin", false, true).unwrap());

    let recorded = moves::record_upload(&w.db, "root-1", "/a.bin", &sent, b"sent", 0).unwrap();

    assert!(recorded.is_none());
    assert_eq!(w.db.get_file("root-1", "/a.bin").unwrap().unwrap().server_version, 3);
}

// ── one file, one row ────────────────────────────────────────────────────────

/// `/n.txt` was moved to `/d/a.txt`, and before that was dealt with the
/// online-only `/a.txt` replaced it there.
fn replaced_before_its_move_was_seen(w: &World) -> Vec<u8> {
    w.folder("/d", true);
    w.hydrated("/n.txt");
    w.online("/a.txt");
    let a = w.fs.identity(&w.abs("/a.txt")).unwrap();
    w.mv("/n.txt", "/d/a.txt");
    w.mv("/a.txt", "/d/a.txt");
    a
}

#[tokio::test]
async fn a_late_move_does_not_take_the_identity_of_the_file_that_replaced_it() {
    let mut w = World::new().await;
    let a = replaced_before_its_move_was_seen(&w);
    let n = w.db.get_file("root-1", "/n.txt").unwrap().unwrap().file_identity.unwrap();

    // The check before the move was still true; the user was faster than the move.
    assert!(moves::apply_move(&w.db, &*w.fs, &w.root, "/n.txt", "/d/a.txt").unwrap());

    let row = w.db.get_file("root-1", "/d/a.txt").unwrap().unwrap();
    assert_eq!(row.file_identity, Some(n));
    assert_ne!(row.sync_status, SyncStatus::Synced);
    let file_id = i64::from_le_bytes(a[8..16].try_into().unwrap());
    let on_disk = w.abs("/d/a.txt").to_string_lossy().into_owned();
    let (path, _) = moves::hydration_target(&w.db, "srv-1", "/a.txt", &on_disk, file_id).unwrap();
    assert_eq!(path, "/a.txt");

    let replaced = w.move_mock("/n.txt", "/d/a.txt", 200).await;
    let deleted = w.delete_mock("/d/a.txt").await;
    let moved = w.move_mock("/a.txt", "/d/a.txt", 200).await;
    let kept = w.server.mock("DELETE", FILES)
        .match_query(Matcher::UrlEncoded("path".into(), "/a.txt".into()))
        .expect(0)
        .create_async().await;
    w.gone("/a.txt");
    w.came("/d/a.txt");
    for _ in 0..3 {
        w.cycle().await;
    }

    replaced.assert_async().await;
    deleted.assert_async().await;
    moved.assert_async().await;
    kept.assert_async().await;
    assert!(w.db.get_file("root-1", "/a.txt").unwrap().is_none());
    assert_eq!(w.db.get_file("root-1", "/d/a.txt").unwrap().unwrap().file_identity, Some(a));
}

/// As earlier versions left it: the other row took the identity, and the file
/// was then opened and filled with that row's content.
#[tokio::test]
async fn a_file_filled_from_another_row_does_not_count_as_an_edit_that_arrived() {
    let mut w = World::new().await;
    let a = replaced_before_its_move_was_seen(&w);
    let row = w.db.get_file("root-1", "/n.txt").unwrap().unwrap();
    w.db.delete_file_record("root-1", "/n.txt").unwrap();
    w.db.upsert_synced_with_version("root-1", "/d/a.txt", row.size, row.mtime, row.server_hash.as_deref().unwrap(), 3).unwrap();
    w.db.set_file_identity("root-1", "/d/a.txt", &a).unwrap();
    w.db.set_status("root-1", "/a.txt", SyncStatus::Disappeared).unwrap();
    // Hydration keeps the size and mtime of the placeholder.
    let path = w.abs("/d/a.txt");
    let mtime = path.metadata().unwrap().modified().unwrap();
    std::fs::write(&path, "content of /n.txt").unwrap();
    std::fs::File::options().write(true).open(&path).unwrap().set_modified(mtime).unwrap();
    w.fs.dehydrated.lock().unwrap().remove(&a);
    let size = path.metadata().unwrap().len() as i64;
    let a_row = w.db.get_file("root-1", "/a.txt").unwrap().unwrap();
    assert_eq!(a_row.size, size, "the two contents are equally long");
    let no_delete = w.no_delete().await;

    for _ in 0..3 {
        w.cycle().await;
    }

    no_delete.assert_async().await;
    assert!(w.db.get_file("root-1", "/a.txt").unwrap().is_some());
}

/// Two folders naming one, as left by renames made while the client was stopped.
#[tokio::test]
async fn a_walk_parts_rows_that_name_the_same_folder_and_the_next_rename_and_delete_stay_apart() {
    let mut w = World::new().await;
    w.folder("/x", true);
    w.folder("/y", true);
    w.hydrated("/x/new.txt");
    w.hydrated("/y/old.txt");
    let identity = |w: &World, rel: &str| w.fs.identity(&w.abs(rel)).unwrap();
    let row = |w: &World, rel: &str| w.db.get_file("root-1", rel).unwrap().and_then(|r| r.file_identity);
    w.db.set_file_identity("root-1", "/x", &identity(&w, "/y")).unwrap();
    let none_yet = w.no_delete().await;

    w.walk();
    w.cycle().await;

    assert_eq!(row(&w, "/x"), Some(identity(&w, "/x")));
    assert_eq!(row(&w, "/y"), Some(identity(&w, "/y")));
    assert!(w.db.list_moves("root-1").unwrap().is_empty());
    none_yet.assert_async().await;
    none_yet.remove_async().await;

    let renamed = w.move_mock("/x", "/z", 200).await;
    w.mv("/x", "/z");
    w.walk();
    w.cycle().await;
    renamed.assert_async().await;
    assert_eq!(row(&w, "/z"), Some(identity(&w, "/z")));

    let _stat = w.stat_mock(&["/z", "/z/new.txt"], &[]).await;
    let other = w.server.mock("DELETE", FILES)
        .match_query(Matcher::Regex("path=%2Fy".into()))
        .expect(0)
        .create_async().await;
    let _own = w.server.mock("DELETE", FILES)
        .match_query(Matcher::Regex("path=%2Fz".into()))
        .with_status(204)
        .expect_at_least(1)
        .create_async().await;
    std::fs::remove_dir_all(w.abs("/z")).unwrap();
    w.gone("/z/new.txt");
    w.gone("/z");
    for _ in 0..4 {
        w.walk();
        w.cycle().await;
    }

    other.assert_async().await;
    _own.assert_async().await;
    assert!(w.db.get_file("root-1", "/y/old.txt").unwrap().is_some() && w.abs("/y/old.txt").exists());
}

#[tokio::test]
async fn a_walk_parts_rows_that_name_the_same_file() {
    let mut w = World::new().await;
    w.hydrated("/vora.txt");
    w.online("/vorb.txt");
    let kept = w.fs.identity(&w.abs("/vorb.txt")).unwrap();
    w.db.set_file_identity("root-1", "/vora.txt", &kept).unwrap();
    let no_delete = w.no_delete().await;

    w.walk();
    w.cycle().await;

    let id = |rel: &str| w.db.get_file("root-1", rel).unwrap().unwrap().file_identity;
    assert_eq!(id("/vorb.txt"), Some(kept));
    assert_eq!(id("/vora.txt"), Some(w.fs.identity(&w.abs("/vora.txt")).unwrap()));
    assert!(w.db.list_moves("root-1").unwrap().is_empty());
    no_delete.assert_async().await;
}

/// The user puts a new file under the name while "free up space" is at it: at
/// whatever moment, its bytes stay, and it is never marked as on the server.
#[tokio::test]
async fn a_new_file_put_at_the_path_while_it_is_freed_keeps_its_bytes() {
    for reads in 1..12 {
        let w = World::new().await;
        w.hydrated("/a.bin");
        std::fs::write(w.abs("/new"), "never uploaded").unwrap();
        let new = w.fs.identity(&w.abs("/new")).unwrap();
        *w.fs.race.lock().unwrap() = Some(crate::sync::local_fs::Race {
            reads,
            from: w.abs("/new"),
            to:   w.abs("/a.bin"),
            bin:  w.tmp.path().join("bin"),
            done: false,
        });

        moves::free_up_with(&w.db, &*w.fs, Path::new(&w.root.local_path), |_, _| Ok(()));
        moves::mark_synced(&w.db, &*w.fs, "root-1", &w.abs("/a.bin"), "/a.bin").unwrap();

        assert!(!w.fs.dehydrated.lock().unwrap().contains(&new), "emptied after {reads} reads");
        assert!(!w.fs.marked.lock().unwrap().contains_key(&new), "marked after {reads} reads");
    }
}

#[tokio::test]
async fn a_file_replaced_while_a_move_is_applied_does_not_give_the_row_its_identity() {
    for reads in 1..12 {
        let w = World::new().await;
        w.hydrated("/a.bin");
        let own = w.fs.identity(&w.abs("/a.bin")).unwrap();
        std::fs::rename(w.abs("/a.bin"), w.abs("/b.bin")).unwrap();
        std::fs::write(w.abs("/new"), "never uploaded").unwrap();
        *w.fs.race.lock().unwrap() = Some(crate::sync::local_fs::Race {
            reads,
            from: w.abs("/new"),
            to:   w.abs("/b.bin"),
            bin:  w.tmp.path().join("bin"),
            done: false,
        });

        moves::apply_move(&w.db, &*w.fs, &w.root, "/a.bin", "/b.bin").unwrap();

        if let Some(row) = w.db.get_file("root-1", "/b.bin").unwrap() {
            assert_eq!(row.file_identity, Some(own), "after {reads} reads");
        }
    }
}

#[tokio::test]
async fn a_file_marked_in_sync_is_not_opened_to_mark_it_again() {
    let w = World::new().await;
    w.hydrated("/a.bin");
    let holds = || w.fs.holds.load(std::sync::atomic::Ordering::SeqCst);
    let mark = || moves::mark_synced(&w.db, &*w.fs, "root-1", &w.abs("/a.bin"), "/a.bin").unwrap();

    w.fs.marked.lock().unwrap().clear();
    mark();
    assert_eq!(holds(), 1);
    mark();
    assert_eq!(holds(), 1);

    // As Windows does when the file is written to.
    w.fs.marked.lock().unwrap().clear();
    mark();
    assert_eq!(holds(), 2);
}

/// A new file goes over the row of the file that was renamed away unseen; the
/// rename is applied while the new content is on its way.
#[tokio::test]
async fn an_upload_answer_does_not_put_the_row_of_another_file_in_sync() {
    let w = World::new().await;
    w.hydrated("/a.bin");
    let old = w.fs.identity(&w.abs("/a.bin")).unwrap();
    w.mv("/a.bin", "/c.bin");
    std::fs::write(w.abs("/a.bin"), "new content").unwrap();
    let meta = w.abs("/a.bin").metadata().unwrap();
    let mtime = meta.modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    w.db.set_staged_metadata("root-1", "/a.bin", meta.len() as i64, mtime).unwrap();
    w.db.set_status("root-1", "/a.bin", SyncStatus::Pending).unwrap();
    let sent = sent_for(&w, "/a.bin");
    moves::apply_move(&w.db, &*w.fs, &w.root, "/a.bin", "/c.bin").unwrap();

    let recorded = upload_answer(&w, "/a.bin", &sent).unwrap();

    assert_eq!((recorded.path.as_str(), recorded.clean), ("/c.bin", false));
    let row = w.db.get_file("root-1", "/c.bin").unwrap().unwrap();
    assert_eq!((row.sync_status, row.file_identity), (SyncStatus::Pending, Some(old)));
}

/// A file moved over another one out of a folder that was then renamed: the
/// folder's row must not undo, every time, that the server has it there.
#[tokio::test]
async fn a_file_moved_over_another_out_of_a_vanished_folder_is_deleted_at_its_old_path() {
    let mut w = World::new().await;
    w.folder("/d", true);
    w.folder("/e", false);
    w.hydrated("/d/a.txt");
    w.hydrated("/e/a.txt");
    let row = w.db.get_file("root-1", "/e/a.txt").unwrap().unwrap();
    let identity = row.file_identity.clone().unwrap();
    w.mv("/e/a.txt", "/d/a.txt");
    w.mv("/e", "/f");
    // Uploaded over the old file meanwhile.
    w.db.upsert_synced_with_version("root-1", "/d/a.txt", row.size, row.mtime, &row.content_hash, 2).unwrap();
    w.db.set_file_identity("root-1", "/d/a.txt", &identity).unwrap();
    w.db.mark_disappeared("root-1", "/e/a.txt").unwrap();
    w.db.mark_disappeared("root-1", "/e").unwrap();
    let _stat = w.stat_mock(&["/e/a.txt"], &[]).await;
    let deleted = w.delete_mock("/e/a.txt").await;

    for _ in 0..3 {
        w.cycle().await;
    }

    deleted.assert_async().await;
    assert!(w.db.get_file("root-1", "/e/a.txt").unwrap().is_none());
    assert_eq!(w.db.get_file("root-1", "/d/a.txt").unwrap().unwrap().sync_status, SyncStatus::Synced);
}

/// `/from` replaces `/to` after the given number of looks at the disk.
fn replaced_after(w: &World, reads: usize, from: &str, to: &str) {
    *w.fs.race.lock().unwrap() = Some(crate::sync::local_fs::Race {
        reads,
        from: w.abs(from),
        to:   w.abs(to),
        bin:  w.tmp.path().join("bin"),
        done: false,
    });
}

#[tokio::test]
async fn a_file_replaced_while_it_is_staged_is_not_written_half_as_one_and_half_as_the_other() {
    for by_walk in [false, true] {
        for reads in 1..20 {
            let w = World::new().await;
            w.hydrated("/a.bin");
            std::fs::write(w.abs("/a.bin"), "edited").unwrap();
            std::fs::write(w.abs("/new"), "put there by the user").unwrap();
            replaced_after(&w, reads, "/new", "/a.bin");

            if by_walk { w.walk() } else { w.came("/a.bin") }

            let row = w.db.get_file("root-1", "/a.bin").unwrap().unwrap();
            if row.sync_status == SyncStatus::Pending && !row.content_hash.is_empty() {
                let is = |content: &str| {
                    row.content_hash == blake3::hash(content.as_bytes()).as_bytes() && row.size == content.len() as i64
                };
                assert!(is("edited") || is("put there by the user"), "walk {by_walk}, after {reads} reads");
            }
        }
    }
}

/// A copy of an online-only file, replaced by that very file: it must go on
/// under the row there, or nothing follows it any more.
#[tokio::test]
async fn an_online_file_that_replaced_its_own_copy_is_followed_at_the_new_path() {
    let mut w = World::new().await;
    w.online("/a (2).txt");
    let row = w.db.get_file("root-1", "/a (2).txt").unwrap().unwrap();
    let own = row.file_identity.clone().unwrap();
    w.mv("/a (2).txt", "/a.txt");
    // The row of the copy that was there before.
    w.db.upsert_synced_with_version("root-1", "/a.txt", row.size, row.mtime, &row.content_hash, 0).unwrap();
    w.db.set_file_identity("root-1", "/a.txt", b"of a file that is gone").unwrap();
    w.db.mark_disappeared("root-1", "/a (2).txt").unwrap();
    let _stat = w.stat_mock(&["/a (2).txt"], &[]).await;
    let _deleted = w.delete_mock("/a (2).txt").await;

    w.cycle().await;

    assert_eq!(w.db.get_file("root-1", "/a.txt").unwrap().unwrap().file_identity, Some(own));
}

#[tokio::test]
async fn a_never_sent_row_under_an_online_only_file_does_not_become_in_sync() {
    let w = World::new().await;
    w.online("/x.txt");
    std::fs::write(w.abs("/c.txt"), "new").unwrap();
    w.came("/c.txt");
    // Staged while the file was being replaced, so without an identity.
    w.db.clear_file_identity("root-1", "/c.txt").unwrap();
    // The online file replaces the new one, and only the removal is reported.
    w.mv("/x.txt", "/c.txt");
    w.db.mark_disappeared("root-1", "/c.txt").unwrap();

    w.cycle().await;

    assert!(w.db.get_file("root-1", "/c.txt").unwrap().is_none_or(|r| r.sync_status != SyncStatus::Synced));
}

// ── what happens to a file while it is uploaded ──────────────────────────────

/// A file the server does not have yet, staged.
fn staged_new(w: &World, rel: &str) -> moves::InFlight {
    std::fs::write(w.abs(rel), "new content").unwrap();
    w.came(rel);
    sent_for(w, rel)
}

fn upload_answer(w: &World, rel: &str, sent: &moves::InFlight) -> Option<moves::Recorded> {
    let hash = blake3::hash(b"new content");
    moves::record_upload(&w.db, "root-1", rel, sent, hash.as_bytes(), 0).unwrap()
}

#[tokio::test]
async fn a_file_deleted_while_it_is_uploaded_stays_to_be_deleted() {
    let mut w = World::new().await;
    w.hydrated("/a.bin");
    std::fs::write(w.abs("/a.bin"), "new content").unwrap();
    w.came("/a.bin");
    let sent = sent_for(&w, "/a.bin");
    std::fs::remove_file(w.abs("/a.bin")).unwrap();
    w.gone("/a.bin");

    assert!(!upload_answer(&w, "/a.bin", &sent).unwrap().clean);

    let row = w.db.get_file("root-1", "/a.bin").unwrap().unwrap();
    assert_eq!(row.sync_status, SyncStatus::Disappeared);
    let delete = w.delete_mock("/a.bin").await;
    for _ in 0..3 {
        w.walk();
        w.cycle().await;
    }
    delete.assert_async().await;
}

#[tokio::test]
async fn a_new_file_renamed_while_it_is_uploaded_is_moved_on_the_server() {
    let mut w = World::new().await;
    let sent = staged_new(&w, "/f.bin");
    w.mv("/f.bin", "/g.bin");
    w.gone("/f.bin");
    w.came("/g.bin");

    let recorded = upload_answer(&w, "/f.bin", &sent).unwrap();

    assert_eq!(recorded.path, "/g.bin");
    let mv = w.move_mock("/f.bin", "/g.bin", 200).await;
    let no_delete = w.no_delete().await;
    w.cycle().await;
    mv.assert_async().await;
    no_delete.assert_async().await;
    let row = w.db.get_file("root-1", "/g.bin").unwrap().unwrap();
    assert_eq!((row.sync_status, row.server_version), (SyncStatus::Synced, 1));
    assert!(w.db.get_file("root-1", "/f.bin").unwrap().is_none());
}

#[tokio::test]
async fn a_new_file_gone_without_a_row_while_it_is_uploaded_is_deleted_again() {
    let mut w = World::new().await;
    let sent = staged_new(&w, "/f.bin");
    std::fs::remove_file(w.abs("/f.bin")).unwrap();
    w.db.delete_file_record("root-1", "/f.bin").unwrap();

    assert!(upload_answer(&w, "/f.bin", &sent).is_none());

    let delete = w.delete_mock("/f.bin").await;
    w.cycle().await;
    delete.assert_async().await;
    assert!(w.db.get_file("root-1", "/f.bin").unwrap().is_none());
}

// ── a server that keeps failing on one move ──────────────────────────────────

/// `/d` renamed to `/e`, which the server has without this client knowing, and
/// answers every move of the folder with HTTP 500.
async fn a_move_the_server_fails_on(w: &mut World) -> Mock {
    w.folder("/d", true);
    w.online("/d/x.bin");
    let failing = w.server.mock("PATCH", FILES)
        .match_body(Matcher::Json(serde_json::json!({"op": "move", "from": "/d", "to": "/e"})))
        .with_status(500)
        .expect_at_least(5)
        .create_async().await;
    w.mv("/d", "/e");
    w.gone("/d");
    failing
}

async fn listing(w: &mut World, dir: &str, files: &[&str]) -> Mock {
    let entries: Vec<_> = files.iter().map(|path| serde_json::json!({"path": path, "is_dir": false})).collect();
    w.server.mock("GET", FILES)
        .match_query(Matcher::UrlEncoded("path".into(), dir.into()))
        .with_header("content-type", "application/json")
        .with_body(serde_json::json!({"entries": entries, "next_cursor": ""}).to_string())
        .create_async().await
}

#[tokio::test]
async fn a_folder_move_the_server_fails_on_goes_over_file_by_file_where_the_target_exists() {
    let mut w = World::new().await;
    let failing = a_move_the_server_fails_on(&mut w).await;
    let _stat = w.server.mock("POST", "/api/v1/sync-roots/srv-1/files/stat")
        .with_header("content-type", "application/json")
        .with_body_from_request(|request| {
            let body = String::from_utf8_lossy(request.body().unwrap()).into_owned();
            let paths: serde_json::Value = serde_json::from_str(&body).unwrap();
            let results: Vec<_> = paths["paths"].as_array().unwrap().iter().map(|p| {
                let live = matches!(p.as_str(), Some("/d/x.bin") | Some("/e"));
                serde_json::json!({"path": p, "found": live, "server_version": 3, "content_hash": "00"})
            }).collect();
            serde_json::json!({ "results": results }).to_string().into_bytes()
        })
        .create_async().await;
    let _theirs = listing(&mut w, "/e", &[]).await;
    let _source = listing(&mut w, "/d", &["/d/x.bin"]).await;
    let file = w.move_mock("/d/x.bin", "/e/x.bin", 200).await;

    for _ in 0..5 {
        w.cycle().await;
    }

    failing.assert_async().await;
    file.assert_async().await;
    assert!(w.db.list_moves("root-1").unwrap().is_empty());
    assert_eq!(w.db.get_file("root-1", "/e/x.bin").unwrap().unwrap().server_version, 4);
}

#[tokio::test]
async fn a_server_that_fails_on_everything_never_costs_a_move() {
    let mut w = World::new().await;
    let failing = a_move_the_server_fails_on(&mut w).await;
    let _stat = w.server.mock("POST", "/api/v1/sync-roots/srv-1/files/stat")
        .with_status(500)
        .create_async().await;

    for _ in 0..12 {
        w.cycle().await;
    }

    failing.assert_async().await;
    assert_eq!(w.db.list_moves("root-1").unwrap().len(), 1);
    assert!(w.abs("/e/x.bin").exists());
}

// ── a folder rename met by a second folder here ──────────────────────────────

#[tokio::test]
async fn a_folder_renamed_on_the_server_goes_into_an_empty_folder_already_here() {
    let w = World::new().await;
    w.folder("/alt", true);
    w.online("/alt/a.bin");
    w.hydrated("/alt/b.bin");
    w.folder("/alt-weg", true);

    let matcher = crate::sync::ignore::IgnoreMatcher::from_patterns("");
    mirror_server_rename(&w.db, &*w.fs, &w.root, &matcher, ("/alt", "/alt-weg"), 0, true, true, |_| {}).unwrap();

    assert!(!w.abs("/alt").exists());
    assert!(w.abs("/alt-weg/a.bin").exists() && w.abs("/alt-weg/b.bin").exists());
    assert!(w.db.get_file("root-1", "/alt-weg/a.bin").unwrap().is_some());
    assert!(w.db.get_file("root-1", "/alt").unwrap().is_none());

    // A name taken there: neither disk nor rows change.
    w.folder("/c", true);
    w.hydrated("/c/a.bin");
    assert!(mirror_server_rename(&w.db, &*w.fs, &w.root, &matcher, ("/c", "/alt-weg"), 0, true, true, |_| {}).is_none());
    assert!(w.abs("/c/a.bin").exists());
    assert!(w.db.get_file("root-1", "/c/a.bin").unwrap().is_some());
}

#[tokio::test]
async fn a_refused_folder_move_whose_content_is_all_here_is_merged_not_renamed() {
    let mut w = World::new().await;
    w.folder("/d", true);
    w.online("/d/x.bin");
    let conflict = w.move_mock("/d", "/e", 409).await;
    let _stat = w.server.mock("POST", "/api/v1/sync-roots/srv-1/files/stat")
        .with_header("content-type", "application/json")
        .with_body(serde_json::json!({ "results": [
            {"path": "/d/x.bin", "found": true, "server_version": 3, "content_hash": "aa"},
            {"path": "/e/y.bin", "found": false},
        ]}).to_string())
        .create_async().await;
    let _theirs = listing(&mut w, "/e", &["/e/y.bin"]).await;
    let _source = listing(&mut w, "/d", &["/d/x.bin"]).await;
    let file = w.move_mock("/d/x.bin", "/e/x.bin", 200).await;

    w.mv("/d", "/e");
    std::fs::write(w.abs("/e/y.bin"), "theirs, here already").unwrap();
    w.gone("/d");
    w.cycle().await;

    conflict.assert_async().await;
    file.assert_async().await;
    assert!(w.db.get_file("root-1", "/e/x.bin").unwrap().is_some());
}

// ── written to with size and time kept ───────────────────────────────────────

impl World {
    /// As a program that keeps the file's size and time writes into it: only
    /// the in-sync mark goes. Returns the new bytes.
    fn edit_keeping_size_and_time(&self, rel: &str) -> Vec<u8> {
        let path = self.abs(rel);
        let time = path.metadata().unwrap().modified().unwrap();
        let mut content = std::fs::read(&path).unwrap();
        content.fill(b'x');
        std::fs::write(&path, &content).unwrap();
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(time).unwrap();
        content
    }

    /// Kept, not called in sync, and staged for upload.
    fn assert_to_be_uploaded(&self, rel: &str, content: &[u8]) {
        assert_eq!(std::fs::read(self.abs(rel)).unwrap(), content);
        assert!(!self.fs.is_dehydrated(&self.abs(rel)));
        assert!(!self.fs.is_in_sync(&self.abs(rel)));
        assert_eq!(self.db.get_file("root-1", rel).unwrap().unwrap().sync_status, SyncStatus::Pending);
    }
}

#[tokio::test]
async fn freeing_up_keeps_and_stages_a_file_written_to_with_size_and_time_kept() {
    let w = World::new().await;
    w.hydrated("/container.bin");
    let content = w.edit_keeping_size_and_time("/container.bin");

    let kept = moves::free_up_with(&w.db, &*w.fs, Path::new(&w.root.local_path), |_, _| Ok(()));

    assert_eq!((kept.unsynced, kept.failed), (1, 0));
    w.assert_to_be_uploaded("/container.bin", &content);
}

#[tokio::test]
async fn a_file_written_to_with_size_and_time_kept_is_not_marked_in_sync_again() {
    let w = World::new().await;
    w.hydrated("/container.bin");
    let content = w.edit_keeping_size_and_time("/container.bin");

    moves::mark_synced(&w.db, &*w.fs, "root-1", &w.abs("/container.bin"), "/container.bin").unwrap();

    w.assert_to_be_uploaded("/container.bin", &content);
}

#[tokio::test]
async fn the_walk_stages_a_file_written_to_with_size_and_time_kept() {
    let w = World::new().await;
    w.hydrated("/container.bin");
    let content = w.edit_keeping_size_and_time("/container.bin");

    w.walk();

    w.assert_to_be_uploaded("/container.bin", &content);
}

#[tokio::test]
async fn a_watcher_event_stages_a_file_written_to_with_size_and_time_kept() {
    let w = World::new().await;
    w.hydrated("/container.bin");
    let content = w.edit_keeping_size_and_time("/container.bin");

    w.came("/container.bin");

    w.assert_to_be_uploaded("/container.bin", &content);
}

#[tokio::test]
async fn a_write_after_the_hash_keeps_the_file_from_being_marked_or_freed() {
    let w = World::new().await;
    w.hydrated("/container.bin");
    let path = w.abs("/container.bin");
    // No mark, the server's bytes: as after a rename there and back.
    let id = w.fs.identity(&path).unwrap();
    w.fs.marked.lock().unwrap().insert(id, false);

    for free in [false, true] {
        let written = path.clone();
        let time = path.metadata().unwrap().modified().unwrap();
        let before = std::fs::read(&path).unwrap();
        *w.fs.after_hash.lock().unwrap() = Some(Box::new(move || {
            std::fs::write(&written, vec![b'x'; before.len()]).unwrap();
            std::fs::File::options().write(true).open(&written).unwrap().set_modified(time).unwrap();
        }));

        if free {
            let kept = moves::free_up_with(&w.db, &*w.fs, Path::new(&w.root.local_path), |_, _| Ok(()));
            assert_eq!(kept.unsynced, 1);
        } else {
            moves::mark_synced(&w.db, &*w.fs, "root-1", &path, "/container.bin").unwrap();
        }

        assert!(w.fs.after_hash.lock().unwrap().is_none(), "not hashed");
        assert!(!w.fs.is_dehydrated(&path));
        assert!(!w.fs.is_in_sync(&path));
        // The server's bytes again for the second round.
        std::fs::write(&path, "content of /container.bin").unwrap();
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(time).unwrap();
    }
}

// ── the server deletes or changes what was written to unnoticed ──────────────

#[derive(Clone, Copy, Debug, PartialEq)]
enum Edit { None, KeepingSizeAndTime, Ordinary }

impl World {
    fn edit(&self, rel: &str, edit: Edit) -> Vec<u8> {
        match edit {
            Edit::None => std::fs::read(self.abs(rel)).unwrap(),
            Edit::KeepingSizeAndTime => self.edit_keeping_size_and_time(rel),
            Edit::Ordinary => {
                std::fs::write(self.abs(rel), "something longer, written by the user").unwrap();
                std::fs::read(self.abs(rel)).unwrap()
            }
        }
    }

    /// The pull: the feed's tombstone, and the end of the cycle.
    async fn server_deletes(&mut self, rel: &str) -> crate::sync::reconcile_incoming_delete::FlushOutcome {
        self.db.mark_pending_incoming_delete("root-1", rel).unwrap();
        let _stat = self.server.mock("POST", "/api/v1/sync-roots/srv-1/files/stat")
            .with_header("content-type", "application/json")
            .with_body(serde_json::json!({"results": [{"path": rel, "found": false}]}).to_string())
            .create_async().await;
        crate::sync::reconcile_incoming_delete::settle_incoming_deletes(
            &self.db, &*self.fs, &self.api, &self.removes, &self.root,
        ).await.unwrap().0
    }
}

#[tokio::test]
async fn a_server_delete_takes_only_what_was_not_written_to() {
    for edit in [Edit::None, Edit::KeepingSizeAndTime, Edit::Ordinary] {
        for walked in [false, true] {
            let mut w = World::new().await;
            w.hydrated("/a.bin");
            let content = w.edit("/a.bin", edit);
            if walked {
                w.walk();
            }

            w.server_deletes("/a.bin").await;

            if edit == Edit::None {
                assert!(!w.abs("/a.bin").exists(), "{edit:?} {walked}");
                assert!(w.db.get_file("root-1", "/a.bin").unwrap().is_none());
            } else {
                assert_eq!(std::fs::read(w.abs("/a.bin")).unwrap(), content, "{edit:?} {walked}");
                let row = w.db.get_file("root-1", "/a.bin").unwrap().unwrap();
                // As a new file: nothing of the deleted one is left on the row.
                assert_eq!((row.sync_status, row.server_hash), (SyncStatus::Pending, None), "{edit:?} {walked}");
            }
        }
    }
}

#[tokio::test]
async fn a_server_delete_of_a_folder_keeps_what_was_written_to() {
    for edit in [Edit::None, Edit::KeepingSizeAndTime, Edit::Ordinary] {
        for tracked in [true, false] {
            if !tracked && edit != Edit::None {
                continue;
            }
            let mut w = World::new().await;
            w.folder("/docs", true);
            w.hydrated("/docs/a.bin");
            if !tracked {
                // A file nobody has noticed yet.
                std::fs::write(w.abs("/docs/new.txt"), "not yet staged").unwrap();
            }
            let content = w.edit("/docs/a.bin", edit);

            let outcome = w.server_deletes("/docs").await;

            assert!(!w.abs("/docs").exists(), "{edit:?}");
            let kept: Vec<_> = outcome.rescued.iter()
                .map(|(rel, copy)| (rel.as_str(), std::fs::read(copy).unwrap()))
                .collect();
            let expected = match (tracked, edit) {
                (false, _) => vec![("/docs/new.txt", b"not yet staged".to_vec())],
                (true, Edit::None) => vec![],
                (true, _) => vec![("/docs/a.bin", content)],
            };
            assert_eq!(kept, expected, "{edit:?} {tracked}");
        }
    }
}

#[tokio::test]
async fn server_content_does_not_go_over_what_was_written_meanwhile() {
    use crate::sync::reconcile::{ensure_unchanged, seen_file};
    for edit in [Edit::None, Edit::KeepingSizeAndTime, Edit::Ordinary] {
        let w = World::new().await;
        w.hydrated("/a.bin");
        let path = w.abs("/a.bin");
        let seen = seen_file(&*w.fs, &path);

        w.edit("/a.bin", edit);

        assert_eq!(ensure_unchanged(&*w.fs, &path, &seen).is_ok(), edit == Edit::None, "{edit:?}");
    }
    // And one that was not there when the change was judged.
    let w = World::new().await;
    let path = w.abs("/new.bin");
    let seen = seen_file(&*w.fs, &path);
    std::fs::write(&path, "the user's").unwrap();
    assert!(ensure_unchanged(&*w.fs, &path, &seen).is_err());
}

#[tokio::test]
async fn a_server_change_over_an_edited_or_unknown_file_is_a_conflict() {
    use crate::sync::LocalChange;
    for edit in [Edit::None, Edit::KeepingSizeAndTime, Edit::Ordinary] {
        let w = World::new().await;
        w.hydrated("/a.bin");
        w.edit("/a.bin", edit);
        let hash = crate::sync::hash_file(&w.abs("/a.bin")).unwrap();

        let change = crate::sync::local_change_of(&w.db, "root-1", "/a.bin", Some(&hash)).unwrap();

        let expected = if edit == Edit::None { LocalChange::None } else { LocalChange::Modified };
        assert_eq!(change, expected, "{edit:?}");
    }
    let w = World::new().await;
    let change = crate::sync::local_change_of(&w.db, "root-1", "/unknown.bin", Some(b"hash")).unwrap();
    assert_eq!(change, LocalChange::Modified);
}

#[tokio::test]
async fn a_walk_leaves_a_staged_server_delete_staged() {
    let mut w = World::new().await;
    w.hydrated("/a.bin");
    w.db.mark_pending_incoming_delete("root-1", "/a.bin").unwrap();

    // Before the flush, as during a long pull or while the user is asked.
    w.walk();
    w.server_deletes("/a.bin").await;

    assert!(!w.abs("/a.bin").exists());
}

// ── a folder deleted and another one renamed onto its name ───────────────────

impl World {
    /// `rmtree(ziel); rename(quelle, ziel)` with the same names inside, as the
    /// watcher reports the removal under load.
    fn replace_a_folder(&self) {
        self.replace_a_folder_quietly();
        for rel in ["/ziel/a.txt", "/ziel/sub/b.txt", "/ziel/sub", "/ziel"] {
            self.gone(rel);
        }
    }

    /// The same with no event at all yet.
    fn replace_a_folder_quietly(&self) {
        for dir in ["/ziel", "/quelle"] {
            self.folder(dir, true);
            self.folder(&format!("{dir}/sub"), true);
            self.hydrated(&format!("{dir}/a.txt"));
            self.hydrated(&format!("{dir}/sub/b.txt"));
        }
        std::fs::rename(self.abs("/ziel"), self.tmp.path().join("deleted")).unwrap();
        self.mv("/quelle", "/ziel");
    }
}

#[tokio::test]
async fn a_folder_that_stands_again_at_the_name_of_a_deleted_one_is_not_deleted() {
    let w = World::new().await;
    w.replace_a_folder();

    for _ in 0..3 {
        moves::resolve_vacated(&w.db, &*w.fs, &w.root).unwrap();
    }

    let batch = w.db.list_pending_batch("root-1", 100).unwrap();
    let folders: Vec<_> = batch.iter()
        .filter(|r| r.is_dir && r.sync_status == SyncStatus::PendingDelete && r.path.starts_with("/ziel"))
        .filter(|r| moves::may_delete(&w.db, &*w.fs, &w.root, r))
        .map(|r| r.path.clone())
        .collect();
    assert_eq!(folders, Vec::<String>::new(), "a DELETE of a folder takes all it holds by then");
}

#[tokio::test]
async fn a_folder_delete_goes_as_one_when_the_server_has_only_what_was_deleted() {
    let mut w = World::new().await;
    w.folder("/ziel", true);
    w.hydrated("/ziel/a.txt");
    std::fs::remove_dir_all(w.abs("/ziel")).unwrap();
    w.db.set_status("root-1", "/ziel", SyncStatus::PendingDelete).unwrap();
    let _stat = w.stat_mock(&["/ziel"], &[]).await;
    let _list = w.lists("/ziel/a.txt", "content of /ziel/a.txt").await;
    let folder = w.delete_mock("/ziel").await;

    let row = w.db.get_file("root-1", "/ziel").unwrap().unwrap();
    let done = moves::delete_folder(&w.db, &w.api, &w.root, &row, &tokio::sync::Semaphore::new(8)).await.unwrap();

    assert_eq!(done, moves::FolderDelete::Deleted);
    folder.assert_async().await;
}

#[tokio::test]
async fn a_folder_delete_takes_no_file_along_that_was_not_deleted_here() {
    let mut w = World::new().await;
    w.folder("/ziel", true);
    w.hydrated("/ziel/a.txt");
    std::fs::remove_dir_all(w.abs("/ziel")).unwrap();
    w.db.set_status("root-1", "/ziel", SyncStatus::PendingDelete).unwrap();
    let _stat = w.stat_mock(&["/ziel"], &[]).await;
    // Another device has written to the file since.
    let _list = w.lists("/ziel/a.txt", "newer").await;
    let delete = w.no_delete().await;

    let row = w.db.get_file("root-1", "/ziel").unwrap().unwrap();
    let done = moves::delete_folder(&w.db, &w.api, &w.root, &row, &tokio::sync::Semaphore::new(8)).await.unwrap();

    assert_eq!(done, moves::FolderDelete::Kept);
    delete.assert_async().await;
    assert!(w.db.get_file("root-1", "/ziel").unwrap().is_none());
    let again: Vec<String> = w.db.list_due_failed_server_changes(i64::MAX).unwrap().into_iter().map(|c| c.server_path).collect();
    assert!(again.contains(&"/ziel/a.txt".to_string()) && again.contains(&"/ziel".to_string()), "{again:?}");
}

#[tokio::test]
async fn a_folder_delete_waits_for_what_is_queued_below_it() {
    let mut w = World::new().await;
    w.folder("/ziel", true);
    w.hydrated("/ziel/a.txt");
    std::fs::remove_dir_all(w.abs("/ziel")).unwrap();
    w.db.set_status("root-1", "/ziel", SyncStatus::PendingDelete).unwrap();
    w.db.set_status("root-1", "/ziel/a.txt", SyncStatus::PendingDelete).unwrap();
    let delete = w.no_delete().await;

    let row = w.db.get_file("root-1", "/ziel").unwrap().unwrap();
    let done = moves::delete_folder(&w.db, &w.api, &w.root, &row, &tokio::sync::Semaphore::new(8)).await.unwrap();

    assert_eq!(done, moves::FolderDelete::Waits);
    delete.assert_async().await;
}

/// One DELETE for a whole tree, a listing per folder, and the queued folders
/// below are answered with it. Until then the rows stay queued.
#[tokio::test]
async fn a_folder_delete_answers_the_folders_below_it() {
    let mut w = World::new().await;
    for dir in ["/ziel", "/ziel/sub"] {
        w.folder(dir, true);
    }
    std::fs::remove_dir_all(w.abs("/ziel")).unwrap();
    for dir in ["/ziel", "/ziel/sub"] {
        w.db.set_status("root-1", dir, SyncStatus::PendingDelete).unwrap();
    }
    let _stat = w.stat_mock(&["/ziel"], &[]).await;
    let row = w.db.get_file("root-1", "/ziel").unwrap().unwrap();

    // An abort or an error half-way: nothing is forgotten.
    assert!(moves::delete_folder(&w.db, &w.api, &w.root, &row, &tokio::sync::Semaphore::new(8)).await.is_err());
    assert_eq!(w.db.list_pending_batch("root-1", 10).unwrap().len(), 2);

    let list = w.server.mock("GET", FILES)
        .match_query(Matcher::Any)
        .with_header("content-type", "application/json")
        .with_body(serde_json::json!({"entries": [], "next_cursor": ""}).to_string())
        .expect(1)
        .create_async().await;
    let folder = w.delete_mock("/ziel").await;
    let done = moves::delete_folder(&w.db, &w.api, &w.root, &row, &tokio::sync::Semaphore::new(8)).await.unwrap();

    assert_eq!(done, moves::FolderDelete::Deleted);
    list.assert_async().await;
    folder.assert_async().await;
    assert!(w.db.list_pending_batch("root-1", 10).unwrap().is_empty());
}

/// Excluded files have no row here: they do not keep a deleted folder alive.
#[tokio::test]
async fn a_folder_delete_takes_along_excluded_files_the_server_has() {
    let mut w = World::new().await;
    w.db.set_ignore_patterns("*.log\nbuild/\n").unwrap();
    w.folder("/ziel", true);
    // An open conflict below holds nothing up either.
    w.hydrated("/ziel/c.txt");
    w.db.set_status("root-1", "/ziel/c.txt", SyncStatus::Conflict).unwrap();
    std::fs::remove_dir_all(w.abs("/ziel")).unwrap();
    w.db.set_status("root-1", "/ziel", SyncStatus::PendingDelete).unwrap();
    let _stat = w.stat_mock(&["/ziel"], &[]).await;
    let entries: Vec<_> = ["/ziel/trace.log", "/ziel/build/out.bin", "/ziel/~x.tmp"]
        .iter()
        .map(|p| serde_json::json!({"path": p, "id": "other", "content_hash": "00"}))
        .collect();
    let _list = w.server.mock("GET", FILES)
        .match_query(Matcher::Any)
        .with_header("content-type", "application/json")
        .with_body(serde_json::json!({"entries": entries, "next_cursor": ""}).to_string())
        .create_async().await;
    let folder = w.delete_mock("/ziel").await;

    let row = w.db.get_file("root-1", "/ziel").unwrap().unwrap();
    let done = moves::delete_folder(&w.db, &w.api, &w.root, &row, &tokio::sync::Semaphore::new(8)).await.unwrap();

    assert_eq!(done, moves::FolderDelete::Deleted);
    folder.assert_async().await;
}

/// The user moves an online-only file and puts another one at its path, the
/// row takes the new file's identity (a walk the move ran into), and only then
/// is the online file reported: it gets its row back, or the upload would go
/// over the only copy of its content.
#[tokio::test]
async fn an_online_file_gets_its_row_back_from_the_new_file_at_its_path_before_the_upload() {
    let w = World::new().await;
    w.online("/a");
    w.mv("/a", "/elsewhere");
    std::fs::write(w.abs("/a"), "something else").unwrap();
    w.db.set_status("root-1", "/a", SyncStatus::Pending).unwrap();
    w.db.set_file_identity("root-1", "/a", &w.fs.identity(&w.abs("/a")).unwrap()).unwrap();

    w.came("/elsewhere");
    let mut batch = w.db.list_pending_batch("root-1", 10).unwrap();
    moves::prepare_upload_batch(&w.db, &*w.fs, &w.root, &mut batch);

    assert!(batch.iter().all(|r| r.path != "/a"), "{batch:?}");
}

/// Folders that are not inside one another are deleted side by side, at most
/// [`moves::FOLDER_DELETES`] requests at a time, and so are the listings below
/// one of them; a folder inside another is answered by that one's delete.
#[tokio::test]
async fn independent_folder_deletes_run_side_by_side() {
    let w = World::new().await;
    let tops: Vec<String> = (0..12).map(|i| format!("/t{i:02}")).collect();
    for dir in tops.iter().cloned().chain(tops.iter().map(|t| format!("{t}/sub"))) {
        w.folder(&dir, true);
        w.db.set_status("root-1", &dir, SyncStatus::PendingDelete).unwrap();
    }
    for top in &tops {
        std::fs::remove_dir_all(w.abs(top)).unwrap();
    }
    let (url, seen) = slow_server();
    let (api, _api_db) = crate::api::authed_for(url, "token");
    let slots = tokio::sync::Semaphore::new(moves::FOLDER_DELETES);
    let rows = w.db.list_pending_batch("root-1", 100).unwrap();
    assert_eq!(rows.len(), 24);

    moves::delete_outermost_first(rows, || false, |row| {
        let (w, api, slots) = (&w, &api, &slots);
        async move {
            if w.db.get_file("root-1", &row.path).unwrap().is_some() {
                let done = moves::delete_folder(&w.db, api, &w.root, &row, slots).await.unwrap();
                assert_eq!(done, moves::FolderDelete::Deleted);
            }
        }
    })
    .await;

    let seen = seen.lock().unwrap();
    let count = |start: &str| seen.requests.iter().filter(|r| r.starts_with(start)).count();
    assert_eq!((count("POST"), count("GET"), count("DELETE")), (12, 24, 12), "{:?}", seen.requests);
    assert!(seen.most > 1 && seen.most <= moves::FOLDER_DELETES, "{} at once", seen.most);
    assert!(w.db.list_pending_batch("root-1", 100).unwrap().is_empty());
}

#[derive(Default)]
struct Seen {
    requests: Vec<String>,
    now:      usize,
    most:     usize,
}

/// Answers each request after a moment: a folder named `t..` has one folder
/// `sub`, which is empty.
fn slow_server() -> (String, Arc<std::sync::Mutex<Seen>>) {
    use std::io::{BufRead as _, BufReader, Read as _, Write as _};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(std::sync::Mutex::new(Seen::default()));
    let shared = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let seen = shared.clone();
            std::thread::spawn(move || -> Option<()> {
                let mut reader = BufReader::new(stream.try_clone().ok()?);
                let mut out = stream;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).ok()? == 0 {
                        return Some(());
                    }
                    let mut length = 0;
                    loop {
                        let mut header = String::new();
                        reader.read_line(&mut header).ok()?;
                        let Some((name, value)) = header.trim_end().split_once(':') else { break };
                        if name.eq_ignore_ascii_case("content-length") {
                            length = value.trim().parse().ok()?;
                        }
                    }
                    reader.read_exact(&mut vec![0; length]).ok()?;
                    {
                        let mut seen = seen.lock().unwrap();
                        seen.requests.push(line.trim().to_string());
                        seen.now += 1;
                        seen.most = seen.most.max(seen.now);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    seen.lock().unwrap().now -= 1;
                    let (status, reply) = if line.starts_with("DELETE") {
                        (204, String::new())
                    } else if line.starts_with("POST") {
                        (200, r#"{"results":[]}"#.to_string())
                    } else {
                        let asked = line.split("path=").nth(1)?.split(['&', ' ']).next()?;
                        let dir = urlencoding::decode(asked).ok()?;
                        let entries = if dir.ends_with("/sub") {
                            serde_json::json!([])
                        } else {
                            serde_json::json!([{"path": format!("{dir}/sub"), "is_dir": true}])
                        };
                        (200, serde_json::json!({"entries": entries, "next_cursor": ""}).to_string())
                    };
                    let text = format!(
                        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{reply}",
                        reply.len()
                    );
                    out.write_all(text.as_bytes()).ok()?;
                }
            });
        }
    });
    (url, seen)
}

// ── folders the pull has not brought yet (their rows) ────────────────────────

/// The files of a new folder are uploaded, the pull is behind, and the user
/// renames the folder: the feed's entry for it must not make it here again.
#[tokio::test]
async fn the_pull_does_not_make_a_folder_again_whose_files_have_just_left_it() {
    let w = World::new().await;
    w.hydrated("/quelle/a.txt");
    w.mv("/quelle", "/ziel");

    let made = crate::sync::reconcile::before_write(&w.db, &*w.fs, &w.root, &w.abs("/quelle"), "/quelle");

    assert!(made.is_err(), "the folder would be made again");
    // Another device's new folder, also one named like a folder with files here.
    w.hydrated("/bleibt/b.txt");
    for rel in ["/neu", "/bleibt"] {
        crate::sync::reconcile::before_write(&w.db, &*w.fs, &w.root, &w.abs(rel), rel).unwrap();
    }
}

/// The same, noticed before the feed's entry came: the server's folder is left
/// empty by the file's move and has no row here that would delete it.
#[tokio::test]
async fn a_folder_without_a_row_left_empty_by_a_move_is_removed_from_the_server() {
    let mut w = World::new().await;
    w.folder("/ziel", true);
    w.hydrated("/quelle/a.txt");
    w.mv("/quelle/a.txt", "/ziel/a.txt");
    std::fs::remove_dir(w.abs("/quelle")).unwrap();
    w.gone("/quelle/a.txt");
    w.came("/ziel/a.txt");
    let moved = w.move_mock("/quelle/a.txt", "/ziel/a.txt", 200).await;
    let _list = w.server.mock("GET", FILES)
        .match_query(Matcher::Any)
        .with_header("content-type", "application/json")
        .with_body(r#"{"entries": [], "next_cursor": ""}"#)
        .create_async().await;
    let folder = w.delete_mock("/quelle").await;

    w.cycle().await;
    w.cycle().await;

    moved.assert_async().await;
    folder.assert_async().await;
}

/// A folder that is still here keeps its place on the server, however empty.
#[tokio::test]
async fn a_folder_that_still_stands_is_not_removed_when_a_file_leaves_it() {
    let mut w = World::new().await;
    w.folder("/ziel", true);
    w.hydrated("/quelle/a.txt");
    w.mv("/quelle/a.txt", "/ziel/a.txt");
    w.gone("/quelle/a.txt");
    w.came("/ziel/a.txt");
    let moved = w.move_mock("/quelle/a.txt", "/ziel/a.txt", 200).await;
    let delete = w.no_delete().await;

    w.cycle().await;
    w.cycle().await;

    moved.assert_async().await;
    delete.assert_async().await;
}

/// The tombstones of a deleted folder come in while another one, with the same
/// names in it, stands at its place: what the server has there stays.
#[tokio::test]
async fn a_folder_delete_coming_back_leaves_the_folder_that_took_the_name() {
    for noticed in [false, true] {
        let mut w = World::new().await;
        w.replace_a_folder_quietly();
        for rel in ["/ziel", "/ziel/a.txt", "/ziel/sub", "/ziel/sub/b.txt"] {
            w.db.set_status("root-1", rel, SyncStatus::PendingIncomingDelete).unwrap();
        }
        if noticed {
            for rel in ["/ziel/a.txt", "/ziel/sub/b.txt", "/ziel/sub", "/ziel"] {
                w.gone(rel);
            }
            w.walk();
        }
        let _stat = w.server.mock("POST", "/api/v1/sync-roots/srv-1/files/stat")
            .with_header("content-type", "application/json")
            .with_body(r#"{"results": []}"#)
            .create_async().await;

        crate::sync::reconcile_incoming_delete::settle_incoming_deletes(&w.db, &*w.fs, &w.api, &w.removes, &w.root)
            .await
            .unwrap();

        for (rel, content) in [("/ziel/a.txt", "content of /quelle/a.txt"), ("/ziel/sub/b.txt", "content of /quelle/sub/b.txt")] {
            assert_eq!(std::fs::read_to_string(w.abs(rel)).ok().as_deref(), Some(content), "noticed: {noticed}");
        }
    }
}

// ── a link where a renamed folder was (ADR-0105) ─────────────────────────────

/// `from` with a local and two online-only files, renamed to `to` while nothing
/// is noticed, a link at `from` pointing at `target`, and a new file that sorts
/// after all of them.
#[cfg(unix)]
fn renamed_and_linked(w: &World, from: &str, to: &str, outside: bool) {
    w.folder(from, true);
    w.folder(&format!("{from}/sub"), true);
    w.hydrated(&format!("{from}/a.txt"));
    w.online(&format!("{from}/online.txt"));
    w.online(&format!("{from}/sub/b.txt"));
    w.mv(from, to);
    let target = if outside { w.tmp.path().join("outside") } else { w.abs(to) };
    std::fs::create_dir_all(&target).unwrap();
    std::os::unix::fs::symlink(target, w.abs(from)).unwrap();
    std::fs::write(w.abs("/zzz.txt"), "new").unwrap();
}

#[cfg(unix)]
fn assert_followed(w: &World, from: &str, to: &str) {
    for name in ["a.txt", "online.txt", "sub/b.txt"] {
        let row = w.db.get_file("root-1", &format!("{to}/{name}")).unwrap();
        assert!(row.is_some_and(|r| r.server_hash.is_some()), "{to}/{name} has lost its row");
        assert!(w.abs(&format!("{to}/{name}")).is_file());
        assert!(w.db.get_file("root-1", &format!("{from}/{name}")).unwrap().is_none());
    }
    let owed: Vec<_> = w.db.list_moves("root-1").unwrap().into_iter()
        .map(|o| (o.from_path, o.to_path, o.is_delete))
        .collect();
    assert_eq!(owed, [(from.to_string(), to.to_string(), false)]);
}

/// The walk after a start: it neither stops at the link nor forgets the rows,
/// whichever of the two names it comes to first.
#[cfg(unix)]
#[tokio::test]
async fn a_walk_follows_a_folder_renamed_and_replaced_by_a_link() {
    for (from, to, outside) in
        [("/hinter", "/echt", false), ("/alt", "/neu", false), ("/hinter", "/echt", true), ("/alt", "/neu", true)]
    {
        let mut w = World::new().await;
        renamed_and_linked(&w, from, to, outside);

        w.walk();

        assert_followed(&w, from, to);
        let new = w.db.get_file("root-1", "/zzz.txt").unwrap();
        assert_eq!(new.map(|r| r.sync_status), Some(SyncStatus::Pending), "{from} → {to}");

        let moved = w.move_mock(from, to, 200).await;
        let delete = w.no_delete().await;
        w.cycle().await;
        w.walk();
        w.cycle().await;
        moved.assert_async().await;
        delete.assert_async().await;
        assert!(w.db.list_moves("root-1").unwrap().iter().all(|o| o.remote_done));
        for name in ["a.txt", "online.txt", "sub/b.txt"] {
            assert!(w.db.get_file("root-1", &format!("{to}/{name}")).unwrap().is_some());
        }
        if outside {
            let through = std::fs::read_dir(w.tmp.path().join("outside")).unwrap().count();
            assert_eq!(through, 0, "nothing was written through the link");
        }
    }
}

/// The same while the client runs: the rename and the link are reported, in
/// either order.
#[cfg(unix)]
#[tokio::test]
async fn events_follow_a_folder_renamed_and_replaced_by_a_link() {
    for link_first in [false, true] {
        let w = World::new().await;
        renamed_and_linked(&w, "/hinter", "/echt", false);
        let rename = || {
            let step = record_rename(&w.db, &*w.fs, &w.root, &w.abs("/hinter"), &w.abs("/echt"));
            if !matches!(step, Ok(RenameStep::Done)) {
                if matches!(step, Ok(RenameStep::StageBoth) | Err(_)) {
                    w.gone("/hinter");
                }
                w.came("/echt");
            }
        };

        if link_first {
            w.came("/hinter");
            rename();
        } else {
            rename();
            w.came("/hinter");
        }
        w.came("/zzz.txt");
        moves::resolve_vacated(&w.db, &*w.fs, &w.root).unwrap();

        assert_followed(&w, "/hinter", "/echt");
    }
}

/// One file renamed and a file symlink left at its old name, pointing at the
/// new one or out of the sync folder: its row follows, the server moves it.
#[cfg(unix)]
#[tokio::test]
async fn a_walk_follows_a_file_renamed_and_replaced_by_a_link() {
    for (from, to, online, outside) in [
        ("/alt.txt", "/neu.txt", true, false),
        ("/neu.txt", "/alt.txt", true, false),
        ("/alt.txt", "/neu.txt", false, false),
        ("/alt.txt", "/neu.txt", true, true),
    ] {
        let mut w = World::new().await;
        if online { w.online(from); } else { w.hydrated(from); }
        w.mv(from, to);
        let target = w.tmp.path().join("outside.txt");
        std::fs::write(&target, "x").unwrap();
        std::os::unix::fs::symlink(if outside { target } else { w.abs(to) }, w.abs(from)).unwrap();
        let case = format!("{from} -> {to}, online {online}, outside {outside}");

        w.walk();

        let row = w.db.get_file("root-1", to).unwrap();
        assert!(row.is_some_and(|r| r.server_hash.is_some()), "{case}: the row is lost");
        assert!(w.db.get_file("root-1", from).unwrap().is_none(), "{case}");

        let moved = w.move_mock(from, to, 200).await;
        let delete = w.no_delete().await;
        w.cycle().await;
        w.walk();
        w.cycle().await;
        moved.assert_async().await;
        delete.assert_async().await;
        assert!(w.db.get_file("root-1", to).unwrap().is_some(), "{case}");
    }
}

/// The same while the client runs, with the link reported before or after the
/// rename.
#[cfg(unix)]
#[tokio::test]
async fn events_follow_a_file_renamed_and_replaced_by_a_link() {
    for link_first in [false, true] {
        let w = World::new().await;
        w.online("/alt.txt");
        w.mv("/alt.txt", "/neu.txt");
        std::os::unix::fs::symlink(w.abs("/neu.txt"), w.abs("/alt.txt")).unwrap();
        let rename = || {
            let step = record_rename(&w.db, &*w.fs, &w.root, &w.abs("/alt.txt"), &w.abs("/neu.txt"));
            if !matches!(step, Ok(RenameStep::Done)) {
                if matches!(step, Ok(RenameStep::StageBoth) | Err(_)) {
                    w.gone("/alt.txt");
                }
                w.came("/neu.txt");
            }
        };

        if link_first {
            w.came("/alt.txt");
            rename();
        } else {
            rename();
            w.came("/alt.txt");
        }
        moves::resolve_vacated(&w.db, &*w.fs, &w.root).unwrap();

        let row = w.db.get_file("root-1", "/neu.txt").unwrap();
        assert!(row.is_some_and(|r| r.server_hash.is_some()), "link first {link_first}: the row is lost");
        assert!(w.db.get_file("root-1", "/alt.txt").unwrap().is_none(), "link first {link_first}");
        let owed: Vec<_> = w.db.list_moves("root-1").unwrap().into_iter()
            .map(|o| (o.from_path, o.to_path, o.is_delete))
            .collect();
        assert_eq!(owed, [("/alt.txt".to_string(), "/neu.txt".to_string(), false)]);
    }
}

// ─── The feed's echo of an own folder delete (ADR-0109) ──────────────────────

/// A tree both sides have, as the feed knows it: every file carries its id.
fn synced_tree(w: &World) -> [&'static str; 3] {
    let files = ["/ziel/a.txt", "/ziel/b.txt", "/ziel/sub/c.txt"];
    w.folder("/ziel", true);
    w.folder("/ziel/sub", true);
    for rel in files.into_iter().chain(["/other.txt"]) {
        w.hydrated(rel);
        w.db.set_server_file_id("root-1", rel, &format!("id of {rel}")).unwrap();
    }
    files
}

/// What the feed says about a deleted file, applied as a pull page does.
fn tombstone(w: &World, rel: &str) {
    let entry = crate::api::ServerFileEntry {
        id: format!("id of {rel}"), path: rel.into(), size: 0, mtime: String::new(), seq: 1,
        content_hash: None, is_deleted: true, updated_at: String::new(),
        server_version: Some(9), is_dir: false,
    };
    crate::sync::reconcile::apply_tombstone(&w.db, "root-1", &entry, Some(&Default::default())).unwrap();
}

async fn lists_tree(w: &mut World, files: &[&str]) -> Mock {
    let entries: Vec<_> = files.iter().map(|rel| serde_json::json!({
        "path": rel, "id": format!("id of {rel}"),
        "content_hash": blake3::hash(format!("content of {rel}").as_bytes()).to_hex().to_string(),
    })).collect();
    w.server.mock("GET", FILES)
        .match_query(Matcher::Any)
        .with_header("content-type", "application/json")
        .with_body(serde_json::json!({"entries": entries, "next_cursor": ""}).to_string())
        .create_async().await
}

/// The folder goes in one DELETE; the tombstones of its files come back. They
/// must not count as someone else's deletions, a foreign one beside them must.
#[tokio::test]
async fn the_echo_of_an_own_folder_delete_is_not_counted_as_incoming() {
    let mut w = World::new().await;
    let files = synced_tree(&w);
    std::fs::remove_dir_all(w.abs("/ziel")).unwrap();
    w.db.set_status("root-1", "/ziel", SyncStatus::PendingDelete).unwrap();
    let _stat = w.stat_mock(&["/ziel"], &[]).await;
    // The server lists one level per request; one answer with all files and no
    // subfolder is the same to the client.
    let _list = lists_tree(&mut w, &files).await;
    let delete = w.delete_mock("/ziel").await;
    let row = w.db.get_file("root-1", "/ziel").unwrap().unwrap();
    let done = moves::delete_folder(&w.db, &w.api, &w.root, &row, &tokio::sync::Semaphore::new(8)).await.unwrap();
    assert_eq!(done, moves::FolderDelete::Deleted);
    delete.assert_async().await;

    for rel in files.into_iter().chain(["/other.txt"]) {
        tombstone(&w, rel);
    }

    let staged: Vec<_> = w.db.list_pending_incoming_deletes("root-1").unwrap().into_iter().map(|r| r.path).collect();
    assert_eq!(staged, vec!["/other.txt".to_string()]);
}

/// The DELETE reached the server, the answer did not: the folder row is still
/// queued (or failed) when the tombstones arrive.
#[tokio::test]
async fn the_echo_of_an_unanswered_folder_delete_is_not_counted_as_incoming() {
    for status in [SyncStatus::PendingDelete, SyncStatus::PendingFailed] {
        let w = World::new().await;
        let files = synced_tree(&w);
        std::fs::remove_dir_all(w.abs("/ziel")).unwrap();
        w.db.set_status("root-1", "/ziel", status).unwrap();

        for rel in files.into_iter().chain(["/other.txt"]) {
            tombstone(&w, rel);
        }

        assert_eq!(w.db.count_pending_incoming_deletes("root-1").unwrap(), 1, "only the foreign one");
        assert!(w.db.get_file("root-1", "/ziel/a.txt").unwrap().is_none());
    }
}

/// A foreign deletion of a file that stands here still counts, even inside a
/// folder queued for deletion.
#[tokio::test]
async fn a_tombstone_for_a_file_on_disk_is_staged_even_under_a_queued_folder() {
    let w = World::new().await;
    synced_tree(&w);
    w.db.set_status("root-1", "/ziel", SyncStatus::PendingDelete).unwrap();

    tombstone(&w, "/ziel/a.txt");

    assert_eq!(w.db.count_pending_incoming_deletes("root-1").unwrap(), 1);
}
