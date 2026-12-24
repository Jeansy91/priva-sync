//! Server tombstones against rows that moved (ADR-0100): feed pages run through
//! the rename pass, the tombstone staging and the final check against a mocked
//! server, in every order and page split. Only the download of a live entry,
//! which needs the engine, is stood in for.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use mockito::{Matcher, ServerGuard};

use super::predicates::detect_renames;
use super::reconcile::{apply_tombstone, settled_by_rename};
use super::reconcile_incoming_delete::settle_incoming_deletes;
use super::ServerRemoves;
use crate::api::{AuthedApi, ServerFileEntry};
use crate::db::{LocalDb, SyncRootEntry, SyncStatus, ROOT_KIND_MOUNT};
use crate::test_support::{sync_root, temp_dir};

/// What the server has at each path now: `(id, content)`.
type State = Arc<Mutex<HashMap<String, (String, String)>>>;

struct World {
    tmp:     tempfile::TempDir,
    db:      LocalDb,
    root:    SyncRootEntry,
    api:     AuthedApi,
    state:   State,
    removes: ServerRemoves,
    _server: ServerGuard,
    _api_db: tempfile::TempDir,
}

fn hash(content: &str) -> Vec<u8> {
    blake3::hash(content.as_bytes()).as_bytes().to_vec()
}

impl World {
    async fn new() -> Self {
        Self::of_kind("owned").await
    }

    async fn of_kind(kind: &str) -> Self {
        let tmp = temp_dir();
        std::fs::create_dir(tmp.path().join("root")).unwrap();
        let db = LocalDb::open(tmp.path().join("db.sqlite")).unwrap();
        let root = SyncRootEntry { kind: kind.to_string(), ..sync_root("r1", tmp.path().join("root")) };
        db.upsert_sync_root("r1", "R", &root.local_path, "srv-1", "on_demand", false, kind).unwrap();
        let state = State::default();
        let mut server = mockito::Server::new_async().await;
        let answers = state.clone();
        server
            .mock("POST", Matcher::Regex("/files/stat$".into()))
            .with_header("content-type", "application/json")
            .with_body_from_request(move |request| {
                let body: serde_json::Value = serde_json::from_slice(request.body().unwrap()).unwrap();
                let state = answers.lock().unwrap();
                let results: Vec<_> = body["paths"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|p| match state.get(p.as_str().unwrap()) {
                        Some((id, content)) => serde_json::json!({
                            "path": p, "found": true, "id": id, "server_version": 9,
                            "size": content.len(), "content_hash": hex::encode(hash(content)),
                        }),
                        None => serde_json::json!({"path": p, "found": false}),
                    })
                    .collect();
                serde_json::json!({ "results": results }).to_string().into_bytes()
            })
            .create_async()
            .await;
        let (api, _api_db) = crate::api::authed_for(server.url(), "token");
        Self { tmp, db, root, api, state, removes: ServerRemoves::default(), _server: server, _api_db }
    }

    fn abs(&self, path: &str) -> PathBuf {
        self.tmp.path().join("root").join(path.trim_start_matches('/'))
    }

    /// A synced file as a move leaves it: on disk, with a row carrying `id`.
    fn local(&self, path: &str, id: &str, content: &str) {
        std::fs::write(self.abs(path), content).unwrap();
        self.db.upsert_synced_with_version("r1", path, content.len() as i64, 0, &hash(content), 3).unwrap();
        if !id.is_empty() {
            self.db.set_server_file_id("r1", path, id).unwrap();
        }
    }

    fn server(&self, path: &str, id: &str, content: &str) {
        self.state.lock().unwrap().insert(path.into(), (id.into(), content.into()));
    }

    /// Stands in for the download of a live entry.
    fn deliver(&self, entry: &ServerFileEntry) {
        let content = self.state.lock().unwrap().get(&entry.path).cloned();
        // A later page may find the path vacated again; nothing to fetch then.
        let Some((id, content)) = content.filter(|(id, _)| *id == entry.id) else { return };
        self.local(&entry.path, &id, &content);
    }

    /// The pages of one pull cycle, as `process_downloads_paged` runs them.
    async fn pull(&self, pages: &[&[ServerFileEntry]]) {
        for page in pages {
            let plan = detect_renames(&self.db.list_server_file_ids("r1").unwrap(), page);
            assert!(plan.renames.is_empty(), "the rows already stand where the server has them");
            for entry in page.iter() {
                if settled_by_rename(&self.db, "r1", &plan, entry) {
                    continue;
                }
                if entry.is_deleted {
                    apply_tombstone(&self.db, "r1", entry).unwrap();
                } else {
                    self.deliver(entry);
                }
            }
        }
        let (_, taken) = settle_incoming_deletes(&self.db, &self.api, &self.removes, &self.root)
            .await
            .unwrap();
        for entry in &taken {
            self.deliver(entry);
        }
    }

    fn assert_kept(&self, path: &str, content: &str) {
        assert_eq!(std::fs::read_to_string(self.abs(path)).ok().as_deref(), Some(content), "{path}");
        let row = self.db.get_file("r1", path).unwrap().unwrap_or_else(|| panic!("no row at {path}"));
        assert_ne!(row.sync_status, SyncStatus::PendingIncomingDelete, "{path}");
    }

    fn assert_removed(&self, path: &str) {
        assert!(!self.abs(path).exists(), "{path} is still on disk");
        assert!(self.db.get_file("r1", path).unwrap().is_none(), "{path} still has a row");
    }
}

fn entry(path: &str, id: &str, content: Option<&str>) -> ServerFileEntry {
    ServerFileEntry {
        id: id.into(),
        path: path.into(),
        size: content.map_or(0, |c| c.len() as i64),
        mtime: String::new(),
        content_hash: content.map(|c| hex::encode(hash(c))),
        is_deleted: content.is_none(),
        updated_at: String::new(),
        server_version: Some(9),
        is_dir: false,
        seq: 0,
    }
}

fn gone(path: &str, id: &str) -> ServerFileEntry {
    entry(path, id, None)
}

/// Every order (forwards and backwards) in every split: one page, one entry per
/// page, and a break after each position.
fn splits(feed: &[ServerFileEntry]) -> Vec<Vec<Vec<ServerFileEntry>>> {
    let mut all = Vec::new();
    for reversed in [false, true] {
        let mut feed = feed.to_vec();
        if reversed {
            feed.reverse();
        }
        all.push(vec![feed.clone()]);
        all.push(feed.iter().map(|e| vec![e.clone()]).collect());
        for i in 1..feed.len() {
            all.push(vec![feed[..i].to_vec(), feed[i..].to_vec()]);
        }
    }
    all
}

async fn run(w: &World, pages: &[Vec<ServerFileEntry>]) {
    let pages: Vec<&[ServerFileEntry]> = pages.iter().map(Vec::as_slice).collect();
    w.pull(&pages).await;
}

#[tokio::test]
async fn replacing_a_file_by_an_online_only_one_keeps_it() {
    // r1 replaced r2: r2 was deleted, r1 moved there.
    let feed = [gone("/r2.txt", "id-r2"), gone("/r1.txt", "tomb-1"), entry("/r2.txt", "id-r1", Some("one"))];
    for pages in splits(&feed) {
        let w = World::new().await;
        w.local("/r2.txt", "id-r1", "one");
        w.server("/r2.txt", "id-r1", "one");
        run(&w, &pages).await;
        w.assert_kept("/r2.txt", "one");
    }
}

#[tokio::test]
async fn swapping_two_names_keeps_both() {
    let feed = [
        gone("/s1.txt", "tomb-1"),
        entry("/s2.txt", "id-s1", Some("one")),
        gone("/s2.txt", "tomb-2"),
        gone("/s1.txt.privasync-swap", "tomb-3"),
        entry("/s1.txt", "id-s2", Some("two")),
    ];
    for pages in splits(&feed) {
        let w = World::new().await;
        w.local("/s1.txt", "id-s2", "two");
        w.local("/s2.txt", "id-s1", "one");
        w.server("/s1.txt", "id-s2", "two");
        w.server("/s2.txt", "id-s1", "one");
        run(&w, &pages).await;
        w.assert_kept("/s1.txt", "two");
        w.assert_kept("/s2.txt", "one");
    }
}

#[tokio::test]
async fn a_chain_of_renames_back_to_the_old_name_keeps_the_file() {
    let feed = [
        gone("/a.txt", "tomb-1"),
        gone("/b.txt", "tomb-2"),
        gone("/c.txt", "tomb-3"),
        entry("/a.txt", "id-a", Some("one")),
    ];
    for pages in splits(&feed) {
        let w = World::new().await;
        w.local("/a.txt", "id-a", "one");
        w.server("/a.txt", "id-a", "one");
        run(&w, &pages).await;
        w.assert_kept("/a.txt", "one");
    }
}

#[tokio::test]
async fn a_new_file_under_a_just_vacated_name_is_kept() {
    let feed = [gone("/a.txt", "tomb-1"), entry("/b.txt", "id-a", Some("one"))];
    for pages in splits(&feed) {
        let w = World::new().await;
        w.local("/b.txt", "id-a", "one");
        w.server("/b.txt", "id-a", "one");
        // Created after the move, not uploaded yet.
        std::fs::write(w.abs("/a.txt"), "new").unwrap();
        w.db.upsert_file("r1", "/a.txt", 3, 0, &hash("new"), SyncStatus::Pending, None).unwrap();
        run(&w, &pages).await;
        w.assert_kept("/a.txt", "new");
        w.assert_kept("/b.txt", "one");
        assert_eq!(w.db.get_file("r1", "/a.txt").unwrap().unwrap().sync_status, SyncStatus::Pending);

        // The same once it is uploaded and known under its own id.
        let w = World::new().await;
        w.local("/b.txt", "id-a", "one");
        w.local("/a.txt", "id-new", "new");
        w.server("/b.txt", "id-a", "one");
        w.server("/a.txt", "id-new", "new");
        run(&w, &pages).await;
        w.assert_kept("/a.txt", "new");
    }
}

#[tokio::test]
async fn a_real_deletion_on_the_server_still_deletes() {
    let feed = [gone("/d.txt", "id-d"), gone("/legacy.txt", "id-l")];
    for pages in splits(&feed) {
        let w = World::new().await;
        w.local("/d.txt", "id-d", "one");
        // A row no pull ever gave an id.
        w.local("/legacy.txt", "", "two");
        run(&w, &pages).await;
        w.assert_removed("/d.txt");
        w.assert_removed("/legacy.txt");
    }
}

/// The server moved the file where this client cannot see it: the tombstone
/// has a new id, and nothing live is left at the path.
#[tokio::test]
async fn a_move_out_of_a_mounts_scope_still_deletes() {
    let w = World::of_kind(ROOT_KIND_MOUNT).await;
    w.local("/m.txt", "id-m", "one");
    w.pull(&[&[gone("/m.txt", "tomb-9")]]).await;
    w.assert_removed("/m.txt");
}

#[tokio::test]
async fn a_row_without_an_id_is_kept_while_the_server_has_the_path() {
    let w = World::new().await;
    w.local("/x.txt", "", "one");
    w.server("/x.txt", "id-x", "one");
    w.pull(&[&[gone("/x.txt", "tomb-1")]]).await;
    w.assert_kept("/x.txt", "one");
    assert_eq!(w.db.server_file_id("r1", "/x.txt").unwrap().as_deref(), Some("id-x"));
}

#[tokio::test]
async fn an_unanswered_check_leaves_the_delete_staged() {
    let mut w = World::new().await;
    w.local("/d.txt", "id-d", "one");
    apply_tombstone(&w.db, "r1", &gone("/d.txt", "id-d")).unwrap();
    let (api, _api_db) = crate::api::authed_for("http://127.0.0.1:9".into(), "token");
    w.api = api;

    assert!(settle_incoming_deletes(&w.db, &w.api, &w.removes, &w.root).await.is_err());
    assert!(w.abs("/d.txt").exists());
    assert_eq!(w.db.list_pending_incoming_deletes("r1").unwrap().len(), 1);
}

/// A local move between staging and flush, or one still unsent.
#[tokio::test]
async fn a_local_move_onto_a_staged_path_is_not_flushed_away() {
    let w = World::new().await;
    w.local("/old.txt", "id-old", "old");
    w.local("/new.txt", "id-new", "new");
    apply_tombstone(&w.db, "r1", &gone("/old.txt", "id-old")).unwrap();

    // /new.txt replaces the file whose delete is staged.
    std::fs::rename(w.abs("/new.txt"), w.abs("/old.txt")).unwrap();
    w.db.record_replaced("r1", "/old.txt", 3, true).unwrap();
    w.db.record_move("r1", "/new.txt", "/old.txt", false, true).unwrap();
    assert!(w.db.list_pending_incoming_deletes("r1").unwrap().is_empty());

    // And a tombstone arriving while that move is unsent stages nothing.
    apply_tombstone(&w.db, "r1", &gone("/old.txt", "id-new")).unwrap();
    assert!(w.db.list_pending_incoming_deletes("r1").unwrap().is_empty());
    w.db.mark_pending_incoming_delete("r1", "/old.txt").unwrap();
    settle_incoming_deletes(&w.db, &w.api, &w.removes, &w.root).await.unwrap();
    assert!(w.abs("/old.txt").exists(), "held until the server has the move");
}
