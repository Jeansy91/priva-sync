//! Server tombstones against rows that moved (ADR-0101): feed pages run through
//! the rename pass, the tombstone staging and the final check against a mocked
//! server, in every order and page split. The server is both a current one,
//! which answers with the live row of a path, and an older one, which may
//! answer with a tombstone lying beside it. Only the download of a live entry,
//! which needs the engine, is stood in for.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use mockito::{Matcher, ServerGuard};

use super::predicates::detect_renames;
use super::reconcile::{apply_tombstone, save_unknown_file, settled_by_rename};
use super::local_fs::SystemFs;
use super::reconcile_incoming_delete::{settle_incoming_deletes, Taken};
use super::ServerRemoves;
use crate::api::{AuthedApi, PrefixMoveEvent, ServerFileEntry};
use crate::db::{LocalDb, SyncRootEntry, SyncStatus, ROOT_KIND_MOUNT};
use crate::test_support::{sync_root, temp_dir};

/// What the server has at each path now: `(id, content)`.
type State = Arc<Mutex<HashMap<String, (String, String)>>>;
/// The tombstone each path carries, live row or not.
type Dead = Arc<Mutex<HashMap<String, String>>>;

struct World {
    tmp:     tempfile::TempDir,
    db:      LocalDb,
    root:    SyncRootEntry,
    api:     AuthedApi,
    state:   State,
    dead:    Dead,
    old:     Arc<AtomicBool>,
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

    async fn serving(older: bool) -> Self {
        let w = Self::new().await;
        w.old.store(older, Ordering::Relaxed);
        w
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
        let (dead, old) = (Dead::default(), Arc::new(AtomicBool::new(false)));
        let (tombstones, older) = (dead.clone(), old.clone());
        server
            .mock("POST", Matcher::Regex("/files/stat$".into()))
            .with_header("content-type", "application/json")
            .with_body_from_request(move |request| {
                let body: serde_json::Value = serde_json::from_slice(request.body().unwrap()).unwrap();
                let state = answers.lock().unwrap();
                let tombstones = tombstones.lock().unwrap();
                let results: Vec<_> = body["paths"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|p| {
                        let path = p.as_str().unwrap();
                        let deleted = tombstones.get(path).map(|id| serde_json::json!({
                            "path": p, "found": true, "id": id, "is_deleted": true,
                        }));
                        let live = state.get(path).map(|(id, content)| serde_json::json!({
                            "path": p, "found": true, "id": id, "server_version": 9,
                            "size": content.len(), "content_hash": hex::encode(hash(content)),
                        }));
                        let answer = if older.load(Ordering::Relaxed) { deleted.or(live) } else { live.or(deleted) };
                        answer.unwrap_or_else(|| serde_json::json!({"path": p, "found": false}))
                    })
                    .collect();
                serde_json::json!({ "results": results }).to_string().into_bytes()
            })
            .create_async()
            .await;
        let (api, _api_db) = crate::api::authed_for(server.url(), "token");
        Self { tmp, db, root, api, state, dead, old, removes: ServerRemoves::default(), _server: server, _api_db }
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
        // Content already there is left alone, as `apply_server_change` does.
        if std::fs::read_to_string(self.abs(&entry.path)).is_ok_and(|c| c == content) {
            return;
        }
        self.local(&entry.path, &id, &content);
    }

    /// The pages of one pull cycle, as `process_downloads_paged` runs them.
    async fn pull(&self, pages: &[&[ServerFileEntry]]) {
        let mut taken = Taken::default();
        for page in pages {
            let plan = detect_renames(&self.db.list_server_file_ids("r1").unwrap(), page);
            assert!(plan.renames.is_empty(), "the rows already stand where the server has them");
            taken.note(&self.db, "r1", page, &[]).unwrap();
            for entry in page.iter() {
                if entry.is_deleted {
                    self.dead.lock().unwrap().insert(entry.path.clone(), entry.id.clone());
                }
                if settled_by_rename(&self.db, "r1", &plan, entry) {
                    continue;
                }
                if entry.is_deleted {
                    apply_tombstone(&self.db, "r1", entry, Some(&taken)).unwrap();
                } else {
                    self.deliver(entry);
                }
            }
        }
        let (_, still_there) = settle_incoming_deletes(&self.db, &SystemFs, &self.api, &self.removes, &self.root)
            .await
            .unwrap();
        for entry in &still_there {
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

/// The feed lists by seq: number the entries as written.
fn numbered(mut feed: Vec<ServerFileEntry>) -> Vec<ServerFileEntry> {
    for (i, entry) in feed.iter_mut().enumerate() {
        entry.seq = i as i64 + 1;
    }
    feed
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
    let feed = numbered(vec![gone("/r2.txt", "id-r2"), gone("/r1.txt", "tomb-1"), entry("/r2.txt", "id-r1", Some("one"))]);
    for older in [false, true] {
        for pages in splits(&feed) {
            let w = World::serving(older).await;
            w.local("/r2.txt", "id-r1", "one");
            w.server("/r2.txt", "id-r1", "one");
            run(&w, &pages).await;
            w.assert_kept("/r2.txt", "one");
        }
    }
}

#[tokio::test]
async fn swapping_two_names_keeps_both() {
    let feed = numbered(vec![
        gone("/s2.txt", "tomb-1"),
        gone("/s1.txt", "tomb-2"),
        entry("/s2.txt", "id-s1", Some("one")),
        gone("/s1.txt.privasync-swap", "tomb-3"),
        entry("/s1.txt", "id-s2", Some("two")),
    ]);
    for older in [false, true] {
        for pages in splits(&feed) {
            let w = World::serving(older).await;
            w.local("/s1.txt", "id-s2", "two");
            w.local("/s2.txt", "id-s1", "one");
            w.server("/s1.txt", "id-s2", "two");
            w.server("/s2.txt", "id-s1", "one");
            run(&w, &pages).await;
            w.assert_kept("/s1.txt", "two");
            w.assert_kept("/s2.txt", "one");
        }
    }
}

#[tokio::test]
async fn a_chain_of_renames_back_to_the_old_name_keeps_the_file() {
    let feed = numbered(vec![
        gone("/a.txt", "tomb-1"),
        gone("/b.txt", "tomb-2"),
        gone("/c.txt", "tomb-3"),
        entry("/a.txt", "id-a", Some("one")),
    ]);
    for older in [false, true] {
        for pages in splits(&feed) {
            let w = World::serving(older).await;
            w.local("/a.txt", "id-a", "one");
            w.server("/a.txt", "id-a", "one");
            run(&w, &pages).await;
            w.assert_kept("/a.txt", "one");
        }
    }
}

#[tokio::test]
async fn a_new_file_under_a_just_vacated_name_is_kept() {
    let feed = numbered(vec![gone("/a.txt", "tomb-1"), entry("/b.txt", "id-a", Some("one"))]);
    for older in [false, true] {
        for pages in splits(&feed) {
            let w = World::serving(older).await;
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
            let w = World::serving(older).await;
            w.local("/b.txt", "id-a", "one");
            w.local("/a.txt", "id-new", "new");
            w.server("/b.txt", "id-a", "one");
            w.server("/a.txt", "id-new", "new");
            // Its own entry comes after the tombstone.
            let mut pages = pages.clone();
            let mut echo = entry("/a.txt", "id-new", Some("new"));
            echo.seq = 10;
            pages.push(vec![echo]);
            run(&w, &pages).await;
            w.assert_kept("/a.txt", "new");
        }
    }
}

#[tokio::test]
async fn a_real_deletion_on_the_server_still_deletes() {
    let feed = numbered(vec![gone("/d.txt", "id-d"), gone("/legacy.txt", "id-l")]);
    for older in [false, true] {
        for pages in splits(&feed) {
            let w = World::serving(older).await;
            w.local("/d.txt", "id-d", "one");
            // A row no pull ever gave an id.
            w.local("/legacy.txt", "", "two");
            run(&w, &pages).await;
            w.assert_removed("/d.txt");
            w.assert_removed("/legacy.txt");
        }
    }
}

/// The server moved the file where this client cannot see it: the tombstone
/// has a new id, and nothing live is left at the path.
#[tokio::test]
async fn a_move_out_of_a_mounts_scope_still_deletes() {
    let w = World::of_kind(ROOT_KIND_MOUNT).await;
    w.old.store(true, Ordering::Relaxed);
    w.local("/m.txt", "id-m", "one");
    w.pull(&[&[gone("/m.txt", "tomb-9")]]).await;
    w.assert_removed("/m.txt");
}

#[tokio::test]
async fn a_row_without_an_id_is_kept_while_the_server_has_the_path() {
    let feed = numbered(vec![gone("/x.txt", "tomb-1"), entry("/x.txt", "id-x", Some("one"))]);
    for older in [false, true] {
        for pages in splits(&feed) {
            let w = World::serving(older).await;
            w.local("/x.txt", "", "one");
            w.server("/x.txt", "id-x", "one");
            run(&w, &pages).await;
            w.assert_kept("/x.txt", "one");
        }
    }
}

/// A stat answer saying deleted, as the retry sweep gets one, is no evidence:
/// an older server gives it for a live path.
#[tokio::test]
async fn a_foreign_tombstone_from_stat_stages_nothing() {
    let w = World::new().await;
    w.local("/r.txt", "id-r", "one");
    apply_tombstone(&w.db, "r1", &gone("/r.txt", "id-old"), None).unwrap();
    assert!(w.db.list_pending_incoming_deletes("r1").unwrap().is_empty());
    apply_tombstone(&w.db, "r1", &gone("/r.txt", "id-r"), None).unwrap();
    assert_eq!(w.db.list_pending_incoming_deletes("r1").unwrap().len(), 1);
}

/// Folder moves have no entries for their content, only the event.
#[tokio::test]
async fn a_folder_moved_onto_a_path_calls_off_what_was_staged_below_it() {
    let w = World::new().await;
    std::fs::create_dir(w.abs("/d")).unwrap();
    w.local("/d/x.txt", "id-x", "one");
    let none = Some(&Taken::default());
    apply_tombstone(&w.db, "r1", &gone("/d/x.txt", "id-before"), none).unwrap();
    let moved = PrefixMoveEvent { old_prefix: "/e".into(), new_prefix: "/d".into(), seq: 5 };
    let mut taken = Taken::default();
    taken.note(&w.db, "r1", &[], &[moved]).unwrap();
    assert!(w.db.list_pending_incoming_deletes("r1").unwrap().is_empty());
    assert!(taken.after("/d/x.txt", 4) && !taken.after("/d/x.txt", 6) && !taken.after("/dd", 4));
}

/// A cycle that paused or broke off has staged; the live entry comes later.
#[tokio::test]
async fn a_later_cycle_calls_off_a_delete_staged_earlier() {
    let w = World::serving(true).await;
    w.local("/r.txt", "id-r", "one");
    w.server("/r.txt", "id-r", "one");
    w.dead.lock().unwrap().insert("/r.txt".into(), "id-old".into());
    apply_tombstone(&w.db, "r1", &gone("/r.txt", "id-old"), Some(&Taken::default())).unwrap();
    w.pull(&[&[entry("/r.txt", "id-r", Some("one"))]]).await;
    w.assert_kept("/r.txt", "one");
}

#[tokio::test]
async fn an_unanswered_check_leaves_the_delete_staged() {
    let mut w = World::new().await;
    w.local("/d.txt", "id-d", "one");
    apply_tombstone(&w.db, "r1", &gone("/d.txt", "id-d"), Some(&Taken::default())).unwrap();
    let (api, _api_db) = crate::api::authed_for("http://127.0.0.1:9".into(), "token");
    w.api = api;

    assert!(settle_incoming_deletes(&w.db, &SystemFs, &w.api, &w.removes, &w.root).await.is_err());
    assert!(w.abs("/d.txt").exists());
    assert_eq!(w.db.list_pending_incoming_deletes("r1").unwrap().len(), 1);
}

/// A local move between staging and flush, or one still unsent.
#[tokio::test]
async fn a_local_move_onto_a_staged_path_is_not_flushed_away() {
    let w = World::new().await;
    w.local("/old.txt", "id-old", "old");
    w.local("/new.txt", "id-new", "new");
    apply_tombstone(&w.db, "r1", &gone("/old.txt", "id-old"), Some(&Taken::default())).unwrap();

    // /new.txt replaces the file whose delete is staged.
    std::fs::rename(w.abs("/new.txt"), w.abs("/old.txt")).unwrap();
    w.db.record_replaced("r1", "/old.txt", 3, true, || Ok(true)).unwrap();
    w.db.record_move("r1", "/new.txt", "/old.txt", false, true).unwrap();
    assert!(w.db.list_pending_incoming_deletes("r1").unwrap().is_empty());

    // And a tombstone arriving while that move is unsent stages nothing.
    apply_tombstone(&w.db, "r1", &gone("/old.txt", "id-new"), Some(&Taken::default())).unwrap();
    assert!(w.db.list_pending_incoming_deletes("r1").unwrap().is_empty());
    w.db.mark_pending_incoming_delete("r1", "/old.txt").unwrap();
    settle_incoming_deletes(&w.db, &SystemFs, &w.api, &w.removes, &w.root).await.unwrap();
    assert!(w.abs("/old.txt").exists(), "held until the server has the move");
}

/// An excluded file is never uploaded; the server's content must not be its end,
/// not even on a read-only mount, which overwrites without a conflict.
#[test]
fn a_file_without_a_row_is_copied_aside_before_it_is_replaced() {
    let tmp = temp_dir();
    let db = LocalDb::open(tmp.path().join("db.sqlite")).unwrap();
    let file = tmp.path().join(".env");
    std::fs::write(&file, b"local").unwrap();

    let copy = save_unknown_file(&db, &SystemFs, "r1", "/.env", &file).unwrap().expect("a copy");
    assert_eq!(std::fs::read(copy).unwrap(), b"local");

    db.upsert_file("r1", "/.env", 5, 1, b"h", SyncStatus::Synced, None).unwrap();
    assert!(save_unknown_file(&db, &SystemFs, "r1", "/.env", &file).unwrap().is_none());
}
