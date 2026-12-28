//! Random scenarios against a model of the server (ADR-0101). A user renames,
//! swaps, replaces, edits and deletes while watcher events arrive late, out of
//! order or not at all and sync steps run in between; once things are quiet,
//! disk and server must hold exactly what the user made.
//!
//! The watcher handlers, the walk, the resolve step, the journal, the upload
//! batch filter and the tombstone handling are the real ones. Stood in for: the
//! transfer of one upload or delete, and downloads of live feed entries (this
//! user is the only writer, so there is nothing to fetch).
//!
//! "Free up space" is used on everything at the end. After a folder rename
//! the old name is often taken again at once, and the rename may be reported as
//! Windows does, as a removal and a new entry.
//!
//! In the `events_only` runs no walk happens that the client does not ask for
//! itself (at its start, and where the resolve step needs one), renames are
//! only ever reported the Windows way, and every event arrives, in order. They
//! are held to every online-only file opening as itself. `SIM_COMPLETE=1` asks
//! them for a complete server and a row per file too, which they fail: a walk
//! is what finishes some cases (ADR-0101).
//!
//! In the runs held to contents only and those by events, "free up space" also
//! strikes between any two steps.
//!
//! Rename events come twice at times, and a search by identity may answer with a
//! file's previous place, once, in the client step right after the move.
//!
//! While a page of the feed is applied, the user goes on working and watcher
//! events keep arriving.
//!
//! `SIM_SEEDS=200000` runs more seeds, `SIM_SEED=17` one with its log,
//! `SIM_SHOW=20` prints more failures. A second test also renames folders.

use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use super::events::{record_rename, stage_delete, stage_dir_created_with, stage_upload_with, RenameStep};
use super::ignore::IgnoreMatcher;
use super::paths::skip_linked_rel;
use super::local_fs::{FakeFs, LocalFs, Race};
use super::moves;
use super::predicates::{detect_renames, merge_prefix_moves};
use super::reconcile::{
    another_page, apply_tombstone, earlier_in_page, may_apply_over, mirror_server_rename, refuses_rename, settle_move_echoes,
    settled_by_rename,
    take_unchanged_content, write_gated, PageOutdated,
};
use super::reconcile_incoming_delete::{settle_incoming_deletes, Taken};
use super::download::StagedDownload;
use super::failure::materialise_conflict;
use super::{local_change_of, LocalChange};
use super::resolve_disappeared::resolve_disappeared_for_root;
use super::transfer_decide::upload_is_settled;
use super::walk::reconcile_local_with;
use super::ServerRemoves;
use crate::api::{AuthedApi, PrefixMoveEvent, ServerFileEntry};
use crate::db::{LocalDb, SyncRootEntry, SyncStatus};
use crate::test_support::sync_root;

// ── the server ───────────────────────────────────────────────────────────────

#[derive(Clone, Debug)]
struct Row {
    id:      String,
    path:    String,
    content: Vec<u8>,
    is_dir:  bool,
    version: i64,
    deleted: bool,
    seq:     i64,
}

#[derive(Default)]
struct Server {
    rows:   Vec<Row>,
    events: Vec<(String, String, i64)>,
    seq:    i64,
    ids:    u64,
    /// Whether stat answers as servers did before they preferred the live row.
    old:    bool,
    calls:  Vec<String>,
    /// Told of every answer that is ready; it goes out once the test says so.
    hold:   Option<tokio::sync::mpsc::UnboundedSender<std::sync::mpsc::Sender<()>>>,
}

fn under(path: &str, dir: &str) -> bool {
    path == dir || path.strip_prefix(dir).is_some_and(|r| r.starts_with('/'))
}

fn hex_hash(content: &[u8]) -> String {
    hex::encode(blake3::hash(content).as_bytes())
}

impl Server {
    fn next(&mut self) -> i64 {
        self.seq += 1;
        self.seq
    }
    fn new_id(&mut self) -> String {
        self.ids += 1;
        format!("id-{}", self.ids)
    }
    fn live(&self, path: &str) -> Option<usize> {
        self.rows.iter().position(|r| !r.deleted && r.path == path)
    }
    fn insert(&mut self, path: &str, content: &[u8], is_dir: bool, version: i64) -> String {
        self.ancestors(path);
        let (id, seq) = (self.new_id(), self.next());
        let (path, content) = (path.to_string(), content.to_vec());
        self.rows.push(Row { id: id.clone(), path, content, is_dir, version, deleted: false, seq });
        id
    }
    fn ancestors(&mut self, path: &str) {
        let Some((parent, _)) = path.rsplit_once('/') else { return };
        if !parent.is_empty() && self.live(parent).is_none() {
            self.insert(parent, &[], true, 0);
        }
    }
    fn move_entry(&mut self, from: &str, to: &str, if_match: Option<i64>) -> (u16, String) {
        let Some(i) = self.live(from) else {
            // An implicit folder.
            return (404, "{}".into());
        };
        if if_match.is_some_and(|v| v != self.rows[i].version) || (from != to && self.live(to).is_some()) {
            if self.rows[i].is_dir || if_match.is_some() {
                return (409, format!(r#"{{"server_version":{}}}"#, self.rows[i].version));
            }
            let copy = format!("{to}.conflict.1");
            let content = self.rows[i].content.clone();
            self.insert(&copy, &content, false, 0);
            return (409, format!(r#"{{"server_version":0,"conflict_path":"{copy}"}}"#));
        }
        self.ancestors(to);
        if self.rows[i].is_dir {
            for r in self.rows.iter_mut().filter(|r| !r.deleted && under(&r.path, from)) {
                r.path = format!("{to}{}", &r.path[from.len()..]);
                r.version += 1;
            }
            let seq = self.next();
            self.events.push((from.into(), to.into(), seq));
        } else {
            let (tomb, seq) = (self.new_id(), self.next());
            let mut left = self.rows[i].clone();
            (left.id, left.seq, left.deleted) = (tomb, seq, true);
            let seq = self.next();
            let row = &mut self.rows[i];
            (row.path, row.seq) = (to.into(), seq);
            row.version += 1;
            self.rows.push(left);
        }
        (200, "{}".into())
    }
    fn delete(&mut self, path: &str, if_match: Option<i64>) -> (u16, String) {
        let Some(i) = self.live(path) else { return (404, "{}".into()) };
        if !self.rows[i].is_dir && if_match.is_some_and(|v| v != self.rows[i].version) {
            return (409, format!(r#"{{"server_version":{}}}"#, self.rows[i].version));
        }
        let gone: Vec<usize> = (0..self.rows.len())
            .filter(|&j| !self.rows[j].deleted && under(&self.rows[j].path, path))
            .collect();
        for j in gone {
            let seq = self.next();
            (self.rows[j].deleted, self.rows[j].seq) = (true, seq);
            self.rows[j].version += i64::from(!self.rows[j].is_dir);
        }
        (204, String::new())
    }
    fn stat(&self, path: &str) -> serde_json::Value {
        let newest = |deleted: bool| {
            self.rows.iter().filter(|r| r.path == path && r.deleted == deleted).max_by_key(|r| r.seq)
        };
        let row = if self.old { newest(true).or(newest(false)) } else { newest(false).or(newest(true)) };
        match row {
            Some(r) => serde_json::json!({
                "path": path, "found": true, "id": r.id, "is_deleted": r.deleted, "is_dir": r.is_dir,
                "server_version": r.version, "size": r.content.len(), "content_hash": hex_hash(&r.content),
            }),
            None => serde_json::json!({"path": path, "found": false}),
        }
    }
    fn list(&self, dir: &str) -> serde_json::Value {
        let entries: Vec<_> = self.rows.iter()
            .filter(|r| !r.deleted && r.path.rsplit_once('/').is_some_and(|(p, _)| p == dir.trim_end_matches('/')))
            .map(|r| serde_json::json!({"path": r.path, "is_dir": r.is_dir, "id": r.id, "content_hash": hex_hash(&r.content)}))
            .collect();
        serde_json::json!({"entries": entries, "next_cursor": ""})
    }
    /// `Ok((hash, version))`, or the version that refused it.
    fn upload(&mut self, path: &str, content: &[u8], if_match: i64) -> Result<i64, (i64, String)> {
        match self.live(path) {
            None => {
                self.insert(path, content, false, 0);
                Ok(0)
            }
            Some(i) => {
                let row = &self.rows[i];
                let identical = row.content == content;
                if if_match < 0 && identical {
                    return Ok(row.version);
                }
                if if_match != row.version {
                    return Err((row.version, hex_hash(&row.content)));
                }
                let seq = self.next();
                let row = &mut self.rows[i];
                (row.content, row.seq) = (content.to_vec(), seq);
                row.version += 1;
                Ok(row.version)
            }
        }
    }
}

type Shared = Arc<Mutex<Server>>;

fn decode(value: &str) -> String {
    urlencoding::decode(value).map(|v| v.into_owned()).unwrap_or_default()
}

fn answer(server: &Shared, method: &str, target: &str, if_match: Option<i64>, body: &[u8]) -> (u16, String) {
    let mut s = server.lock().unwrap();
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let param = |name: &str| {
        query.split('&').find_map(|p| p.strip_prefix(name)?.strip_prefix('=')).map(decode).unwrap_or_default()
    };
    let json: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
    let reply = match method {
        "PATCH" => {
            let (from, to) = (json["from"].as_str().unwrap(), json["to"].as_str().unwrap());
            s.move_entry(from, to, if_match)
        }
        "DELETE" => s.delete(&param("path"), if_match),
        "GET" => (200, s.list(&param("path")).to_string()),
        "POST" if path.ends_with("/files/stat") => {
            let results: Vec<_> = json["paths"].as_array().unwrap().iter().map(|p| s.stat(p.as_str().unwrap())).collect();
            (200, serde_json::json!({ "results": results }).to_string())
        }
        _ => (400, "{}".into()),
    };
    if method != "POST" && method != "GET" {
        let what = if method == "PATCH" { String::from_utf8_lossy(body).into_owned() } else { param("path") };
        s.calls.push(format!("{method} {what} If-Match {if_match:?} -> {}", reply.0));
    }
    reply
}

/// A minimal HTTP server on its own threads, connections kept alive.
fn serve(server: Shared) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let server = server.clone();
            std::thread::spawn(move || -> Option<()> {
                stream.set_nodelay(true).ok()?;
                let mut reader = BufReader::new(stream.try_clone().ok()?);
                let mut out = stream;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).ok()? == 0 {
                        return Some(());
                    }
                    let mut parts = line.split_whitespace();
                    let (method, target) = (parts.next()?.to_string(), parts.next()?.to_string());
                    let (mut length, mut if_match) = (0, None);
                    loop {
                        let mut header = String::new();
                        reader.read_line(&mut header).ok()?;
                        let Some((name, value)) = header.trim_end().split_once(':') else { break };
                        match name.to_ascii_lowercase().as_str() {
                            "content-length" => length = value.trim().parse().ok()?,
                            "if-match" => if_match = value.trim().parse().ok(),
                            _ => {}
                        }
                    }
                    let mut body = vec![0; length];
                    reader.read_exact(&mut body).ok()?;
                    let (status, reply) = answer(&server, &method, &target, if_match, &body);
                    let hold = server.lock().unwrap().hold.clone();
                    if let Some(hold) = hold {
                        let (go, wait) = std::sync::mpsc::channel();
                        if hold.send(go).is_ok() {
                            let _ = wait.recv();
                        }
                    }
                    let text = format!(
                        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{reply}",
                        reply.len()
                    );
                    out.write_all(text.as_bytes()).ok()?;
                }
            });
        }
    });
    url
}

// ── the user, the watcher and the client ─────────────────────────────────────

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
    fn pick<T: Clone>(&mut self, items: &[T]) -> Option<T> {
        (!items.is_empty()).then(|| items[self.below(items.len())].clone())
    }
}

#[derive(Debug, Clone)]
enum Event {
    Renamed(String, String),
    Deleted(String),
    Upload(String),
    /// The new name of a rename, the old one being reported on its own.
    Came(String),
}

/// What the harness is told to leave out, to tell causes apart.
#[derive(Clone, Copy, Default)]
struct Ops {
    folder_rename: bool,
    /// Nothing but what the watcher reports, as long as the client runs.
    events_only:   bool,
    /// The user, the watcher and the context menu go on while the client waits
    /// for an answer. Held to contents only: what is moved meanwhile may end up
    /// under a free name next to the one the user gave it.
    in_flight:     bool,
    /// Once the client is quiet, another client deletes or changes a file the
    /// user may just have written to unnoticed.
    other_client:  bool,
    /// Folders are replaced: one deleted, and at once another one renamed, or
    /// made anew with the same names, in its place.
    replace_folder: bool,
}

/// What became of a live entry.
enum Applied {
    Done,
    /// Recorded to be tried again; the cursor moves on.
    Later,
    /// A local move came up: the page stays.
    Outdated,
}

fn entry_of(r: &Row) -> ServerFileEntry {
    ServerFileEntry {
        id: r.id.clone(), path: r.path.clone(), size: r.content.len() as i64, mtime: String::new(),
        content_hash: Some(hex_hash(&r.content)), is_deleted: r.deleted, updated_at: String::new(),
        server_version: Some(r.version), is_dir: r.is_dir, seq: r.seq,
    }
}

struct Case {
    requests: Option<tokio::sync::mpsc::UnboundedReceiver<std::sync::mpsc::Sender<()>>>,
    flight:   Rng,
    _area:    tempfile::TempDir,
    base:     PathBuf,
    bin:      PathBuf,
    /// Outside of where files are looked for.
    deleted:  tempfile::TempDir,
    db:       Arc<LocalDb>,
    fs:       Arc<FakeFs>,
    root:     SyncRootEntry,
    server:   Shared,
    api:      AuthedApi,
    removes:  Arc<ServerRemoves>,
    /// What the user has made: file path to content.
    intended: BTreeMap<String, Vec<u8>>,
    events:   VecDeque<Event>,
    faults:   Vec<String>,
    /// Folder renames mixed with everything else may end in a `(2)` copy. Then
    /// only contents are held to: none may get lost.
    loose:    bool,
    cursor:   i64,
    ops:      Ops,
    /// What the user still has to do.
    users:    usize,
    /// Entries that failed, as `failed_server_changes` keeps them.
    retry:    Vec<String>,
    names:    u64,
    rng:      Rng,
    /// Draws for late events and outdated searches, apart from `rng` so that a
    /// seed's scenario stays what it is.
    late:     Rng,
    /// Draws for edits that keep a file's size and time, apart as well.
    keep:     Rng,
    /// Set once another client has acted: live entries may differ then.
    others:   bool,
    /// Draws for users acting within a step of the client.
    race:     Rng,
    /// The file and its target of the race that is armed.
    racing:   Option<(String, String)>,
    /// What was uploaded from a file that was renamed or deleted before the
    /// answer: the server must keep no copy of it where the user has none.
    raced:    Vec<Vec<u8>>,
    /// Rows seeded without an identity, and whether a race struck: such a row
    /// may have taken another file's, and then stays open, its copy kept.
    legacy:   Vec<String>,
    struck:   bool,
    log:      Vec<String>,
    /// What the user does while the server is still busy with the next upload:
    /// it takes effect there only afterwards.
    slow:     Option<fn(&mut Case)>,
    /// The server stores the next upload, and its answer never arrives.
    unanswered: bool,
    /// Draws for a server that is slow to store an upload.
    lag:        Rng,
}

const FILES: [&str; 8] = ["/a", "/b", "/c", "/d/a", "/d/b", "/d/c", "/e/a", "/e/b"];
const FOLDERS: [&str; 3] = ["/d", "/e", "/f"];

type Failure = String;

impl Case {
    fn abs(&self, rel: &str) -> PathBuf {
        self.base.join(rel.trim_start_matches('/'))
    }

    fn content(&mut self) -> Vec<u8> {
        self.names += 1;
        // Often the same size, so size alone never tells two files apart.
        let tail = if self.rng.chance(30) { "-longer" } else { "" };
        format!("v{:05}{tail}", self.names).into_bytes()
    }

    fn write(&mut self, rel: &str, content: &[u8]) {
        let path = self.abs(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
        // New files often share size and mtime with others; an edit gets an
        // mtime of its own, as a later write would.
        let shared = self.rng.chance(50) && !self.intended.contains_key(rel);
        let secs = if shared { 1_700_000_000 } else { 1_700_000_000 + self.names };
        let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(time).unwrap();
    }

    fn new(seed: u64, db: Arc<LocalDb>, api: AuthedApi, server: Shared, ops: Ops) -> Self {
        let area = tempfile::Builder::new().prefix("priva-sim-").tempdir().unwrap();
        let base = area.path().join("root");
        let bin = area.path().join("bin");
        std::fs::create_dir(&base).unwrap();
        std::fs::create_dir(&bin).unwrap();
        db.clear_for_test();
        let root = sync_root("root-1", &base);
        db.upsert_sync_root("root-1", "R", &root.local_path, "srv-1", "on_demand", false, "owned").unwrap();
                let fs = Arc::new(FakeFs::new(area.path()));
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let (hold, requests) = tokio::sync::mpsc::unbounded_channel();
        *server.lock().unwrap() = Server { old: rng.chance(50), hold: ops.in_flight.then_some(hold), ..Server::default() };
        let mut case = Self {
            _area: area, deleted: crate::test_support::temp_dir(), base, bin, db, fs, root, server, api,
            removes: Default::default(), intended: BTreeMap::new(), events: VecDeque::new(),
            faults: Vec::new(), loose: ops.folder_rename || ops.in_flight || ops.replace_folder, cursor: 0, ops, users: 0, retry: Vec::new(), names: 0, rng, log: Vec::new(),
            others: false,
            late: Rng(seed.wrapping_mul(0xD1B5_4A32_D192_ED03) | 1), keep: Rng(seed.wrapping_mul(0x9FB2_1C65_1E98_DF25) | 1),
            race: Rng(seed.wrapping_mul(0x8CB9_2BA7_2F3D_8DD7) | 1), racing: None, raced: Vec::new(), legacy: Vec::new(), struck: false,
            slow: None, unanswered: false, lag: Rng(seed.wrapping_mul(0xC6A4_A793_5BD1_E995) | 1),
            requests: Some(requests), flight: Rng(seed.wrapping_mul(0xA24B_AED4_963E_E407) | 1),
        };
        let mut paths = FILES.to_vec();
        for _ in 0..2 + case.rng.below(4) {
            let rel = paths.remove(case.rng.below(paths.len()));
            let content = case.content();
            case.seed_file(rel, &content);
        }
        case.cursor = case.server.lock().unwrap().seq;
        case
    }

    fn seed_file(&mut self, rel: &str, content: &[u8]) {
        if let Some((parent, _)) = rel.rsplit_once('/').filter(|(p, _)| !p.is_empty()) {
            std::fs::create_dir_all(self.abs(parent)).unwrap();
            if self.db.get_file("root-1", parent).unwrap().is_none() {
                let id = {
                    let mut s = self.server.lock().unwrap();
                    s.insert(parent, &[], true, 0)
                };
                self.db.upsert_dir("root-1", parent, SyncStatus::Synced).unwrap();
                self.db.set_server_file_id("root-1", parent, &id).unwrap();
                let identity = self.fs.identity(&self.abs(parent)).unwrap();
                self.db.set_file_identity("root-1", parent, &identity).unwrap();
            }
        }
        self.write(rel, content);
        let id = self.server.lock().unwrap().insert(rel, content, false, 3);
        let path = self.abs(rel);
        let meta = path.metadata().unwrap();
        let mtime = meta.modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
        let hash = blake3::hash(content);
        self.db.upsert_synced_with_version("root-1", rel, content.len() as i64, mtime, hash.as_bytes(), 3).unwrap();
        self.db.set_server_file_id("root-1", rel, &id).unwrap();
        let online = self.rng.chance(50);
        // What older versions and programs leave behind: a row without an
        // identity, a placeholder storing a temporary name. Both at once only
        // with local bytes, or nothing could tell the file again.
        let legacy = self.rng.chance(15);
        let stale = self.rng.chance(15) && (!legacy || !online);
        if legacy {
            self.legacy.push(rel.to_string());
            // A row without an identity gets an mtime no other file has. A
            // plain file of the same size and mtime standing at its path is
            // taken for it unread -- by design: reading all of them at the
            // first start is not worth that coincidence (ADR-0101).
            let secs = 1_600_000_000 + self.names;
            let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
            std::fs::File::options().write(true).open(&path).unwrap().set_modified(time).unwrap();
            self.db.upsert_synced_with_version("root-1", rel, content.len() as i64, secs as i64, hash.as_bytes(), 3).unwrap();
        } else {
            self.db.set_file_identity("root-1", rel, &self.fs.identity(&path).unwrap()).unwrap();
        }
        let blob = if stale { format!("{rel}.save-1234.part") } else { rel.to_string() };
        self.fs.placeholder(&path, &blob, online);
        self.fs.note_marked(&crate::identity::read(&path).unwrap(), &path);
        self.intended.insert(rel.to_string(), content.to_vec());
        if legacy || stale {
            self.log.push(format!("  (legacy row {legacy}, stored temporary name {stale})"));
        }
        self.log.push(format!("has {rel} {} {}", String::from_utf8_lossy(content), if online { "online" } else { "local" }));
    }

    fn files(&self) -> Vec<String> {
        self.intended.keys().cloned().collect()
    }

    fn free(&mut self) -> Option<String> {
        let free: Vec<String> = FILES.iter()
            .filter(|p| !self.abs(p).exists())
            .map(|p| p.to_string())
            .collect();
        self.rng.pick(&free)
    }

    fn discard(&mut self, rel: &str) {
        self.names += 1;
        std::fs::rename(self.abs(rel), self.bin.join(format!("{}", self.names))).unwrap();
    }

    fn rename(&mut self, from: &str, to: &str) {
        std::fs::create_dir_all(self.abs(to).parent().unwrap()).unwrap();
        std::fs::rename(self.abs(from), self.abs(to)).unwrap();
        if self.late.chance(15) {
            let identity = self.fs.identity(&self.abs(to)).unwrap();
            self.fs.stale.lock().unwrap().insert(identity, self.abs(from));
        }
        let content = self.intended.remove(from).unwrap();
        self.intended.insert(to.to_string(), content);
    }

    /// A rename as the watcher may report it: as one, or as two events.
    fn renamed(&mut self, from: &str, to: &str) {
        if self.ops.events_only || (self.ops.folder_rename && self.late.chance(30)) {
            self.events.push_back(Event::Deleted(from.into()));
            self.events.push_back(Event::Came(to.into()));
            return;
        }
        if self.rng.chance(60) {
            self.events.push_back(Event::Renamed(from.into(), to.into()));
        } else {
            self.events.push_back(Event::Deleted(from.into()));
            self.events.push_back(Event::Upload(to.into()));
        }
    }

    /// An application opening an online-only file: what Windows would fetch.
    fn resolve_online(&self, rel: &str) -> Result<Vec<u8>, Failure> {
        let path = self.abs(rel);
        let identity = self.fs.identity(&path).unwrap();
        let blob = self.fs.placeholder_path(&path).unwrap_or_default();
        let file_id = identity.get(8..16).map_or(0, |b| i64::from_le_bytes(b.try_into().unwrap()));
        let on_disk = path.to_string_lossy().into_owned();
        let Some((server_path, pinned)) = moves::hydration_target(&self.db, "srv-1", &blob, &on_disk, file_id) else {
            return Err(format!("{rel} (blob {blob}) has no hydration target"));
        };
        let s = self.server.lock().unwrap();
        let i = s.live(&server_path)
            .ok_or_else(|| format!("{rel} (blob {blob}) asks for {server_path}, which the server has not"))?;
        if let Some(pinned) = pinned.filter(|v| *v != s.rows[i].version) {
            return Err(format!("{rel} is pinned to version {pinned}, the server answers {}", s.rows[i].version));
        }
        Ok(s.rows[i].content.clone())
    }

    fn user_op(&mut self, ops: Ops) {
        let files = self.files();
        if ops.replace_folder && self.keep.chance(40) && self.replace_folder() {
            return;
        }
        let kind = self.rng.below(if ops.folder_rename { 10 } else { 9 });
        match kind {
            0 | 1 => {
                let (Some(from), Some(to)) = (self.rng.pick(&files), self.free()) else { return };
                self.log.push(format!("user: rename {from} {to}"));
                self.rename(&from, &to);
                self.renamed(&from, &to);
            }
            2 | 3 => {
                let Some(a) = self.rng.pick(&files) else { return };
                let others: Vec<_> = files.iter().filter(|f| **f != a).cloned().collect();
                let Some(b) = self.rng.pick(&others) else { return };
                self.log.push(format!("user: swap {a} {b}"));
                let tmp = "/swap-tmp";
                self.rename(&a, tmp);
                self.rename(&b, &a);
                self.rename(tmp, &b);
                self.renamed(&a, tmp);
                self.renamed(&b, &a);
                self.renamed(tmp, &b);
            }
            4 => {
                let Some(a) = self.rng.pick(&files) else { return };
                let others: Vec<_> = files.iter().filter(|f| **f != a).cloned().collect();
                let Some(b) = self.rng.pick(&others) else { return };
                self.log.push(format!("user: replace {b} by {a}"));
                self.discard(&b);
                self.intended.remove(&b);
                self.rename(&a, &b);
                self.events.push_back(Event::Deleted(b.clone()));
                self.renamed(&a, &b);
            }
            5 => {
                let Some(a) = self.rng.pick(&files) else { return };
                let mut content = self.content();
                let identity = self.fs.identity(&self.abs(&a)).unwrap();
                // Opening it hydrates it; the end of the run checks what it gets.
                if self.fs.dehydrated.lock().unwrap().contains(&identity) {
                    if self.resolve_online(&a).ok().as_ref() != self.intended.get(&a) {
                        return;
                    }
                    self.fs.dehydrated.lock().unwrap().remove(&identity);
                }
                // A program that keeps the file's size and time (the time of
                // every file here is the same).
                let safe_save = self.rng.chance(30);
                if !safe_save && self.keep.chance(25) {
                    let size = self.intended.get(&a).map_or(content.len(), Vec::len);
                    content.resize(size, b'.');
                    self.log.push(format!("user: edit keeping size and time {a} {}", String::from_utf8_lossy(&content)));
                } else if safe_save {
                    self.log.push(format!("user: safe-save {a} {}", String::from_utf8_lossy(&content)));
                    self.discard(&a);
                } else {
                    self.log.push(format!("user: edit {a} {}", String::from_utf8_lossy(&content)));
                }
                self.write(&a, &content);
                self.intended.insert(a.clone(), content);
                self.events.push_back(Event::Upload(a));
            }
            6 => {
                let Some(a) = self.rng.pick(&files) else { return };
                self.log.push(format!("user: delete {a}"));
                self.discard(&a);
                self.intended.remove(&a);
                self.events.push_back(Event::Deleted(a));
            }
            7 | 8 => {
                let Some(a) = self.free() else { return };
                let content = self.content();
                self.log.push(format!("user: create {a} {}", String::from_utf8_lossy(&content)));
                self.write(&a, &content);
                self.intended.insert(a.clone(), content);
                self.events.push_back(Event::Upload(a));
            }
            _ => {
                let present: Vec<&str> = FOLDERS.iter().copied().filter(|d| self.abs(d).is_dir()).collect();
                let absent: Vec<&str> = FOLDERS.iter().copied().filter(|d| !self.abs(d).exists()).collect();
                let (Some(from), Some(to)) = (self.rng.pick(&present), self.rng.pick(&absent)) else { return };
                self.log.push(format!("user: rename folder {from} {to}"));
                std::fs::rename(self.abs(from), self.abs(to)).unwrap();
                let moved: Vec<String> = self.intended.keys().filter(|k| under(k, from)).cloned().collect();
                for path in &moved {
                    let content = self.intended.remove(path).unwrap();
                    self.intended.insert(format!("{to}{}", &path[from.len()..]), content);
                }
                // The old name is taken again at once, before or after the
                // rename is noticed.
                let again = (!moved.is_empty() && self.late.chance(50)).then(|| moved[self.late.below(moved.len())].clone());
                let first = self.late.chance(50);
                if !first {
                    self.renamed(from, to);
                }
                if let Some(path) = again {
                    let content = self.content();
                    self.log.push(format!("user: create {path} {} (old folder name again)", String::from_utf8_lossy(&content)));
                    self.write(&path, &content);
                    self.intended.insert(path.clone(), content);
                    if first {
                        self.renamed(from, to);
                    }
                    self.events.push_back(Event::Came(from.into()));
                    self.events.push_back(Event::Upload(path));
                } else if first {
                    self.renamed(from, to);
                }
            }
        }
    }

    /// `rmtree(to)`, then `from` takes its name, or a new folder with files of
    /// the same names does.
    fn replace_folder(&mut self) -> bool {
        let present: Vec<&str> = FOLDERS.iter().copied()
            .filter(|d| self.intended.keys().any(|k| under(k, d)))
            .collect();
        // Only a folder with a row: a walk does not see one without vanish.
        let synced: Vec<&str> = present.iter().copied()
            .filter(|d| self.db.get_file("root-1", d).unwrap().is_some())
            .collect();
        let Some(to) = self.keep.pick(&synced) else { return false };
        let others: Vec<&str> = synced.iter().copied().filter(|d| *d != to).collect();
        let from = self.keep.pick(&others).filter(|_| self.keep.chance(60));
        let old: Vec<String> = self.intended.keys().filter(|k| under(k, to)).cloned().collect();
        for path in &old {
            self.intended.remove(path);
            self.events.push_back(Event::Deleted(path.clone()));
        }
        // Gone for good, as far as the client can find out. Kept elsewhere, as
        // the test host would give their ids to the next new files.
        self.names += 1;
        std::fs::rename(self.abs(to), self.deleted.path().join(format!("{}", self.names))).unwrap();
        self.events.push_back(Event::Deleted(to.into()));
        if let Some(from) = from {
            self.log.push(format!("user: replace folder {to} by {from}"));
            std::fs::rename(self.abs(from), self.abs(to)).unwrap();
            let moved: Vec<String> = self.intended.keys().filter(|k| under(k, from)).cloned().collect();
            for path in &moved {
                let content = self.intended.remove(path).unwrap();
                self.intended.insert(format!("{to}{}", &path[from.len()..]), content);
            }
            self.renamed(from, to);
        } else {
            self.log.push(format!("user: replace folder {to} by a new one"));
            std::fs::create_dir_all(self.abs(to)).unwrap();
            self.events.push_back(Event::Came(to.into()));
            for path in old {
                let content = self.content();
                self.log.push(format!("user: create {path} {}", String::from_utf8_lossy(&content)));
                self.write(&path, &content);
                self.intended.insert(path.clone(), content);
                self.events.push_back(Event::Upload(path));
            }
        }
        true
    }

    /// Now and then a file replaces another while the client is in the middle
    /// of a step: its next look at the disk differs from the last one.
    fn arm_race(&mut self, to: Option<String>) {
        if self.others || !self.race.chance(12) || self.fs.race.lock().unwrap().is_some() {
            return;
        }
        let files = self.files();
        let Some(to) = to.filter(|t| files.contains(t)).or_else(|| self.race.pick(&files)) else { return };
        let others: Vec<String> = files.iter().filter(|f| **f != to).cloned().collect();
        let Some(from) = self.race.pick(&others) else { return };
        self.names += 1;
        let race = Race {
            reads: 1 + self.race.below(4),
            from:  self.abs(&from),
            to:    self.abs(&to),
            bin:   self.bin.join(format!("{}", self.names)),
            done:  false,
        };
        *self.fs.race.lock().unwrap() = Some(race);
        self.racing = Some((from, to));
    }

    /// Note what the race did, if it came to it.
    fn end_race(&mut self) {
        let Some(race) = self.fs.race.lock().unwrap().take() else { return };
        let Some((from, to)) = self.racing.take() else { return };
        if !race.done {
            return;
        }
        self.struck = true;
        self.log.push(format!("  (meanwhile the user replaced {to} by {from})"));
        let content = self.intended.remove(&from).unwrap();
        self.intended.insert(to.clone(), content);
        self.events.push_back(Event::Deleted(to.clone()));
        self.renamed(&from, &to);
    }

    fn deliver(&mut self) {
        if self.events.is_empty() {
            return;
        }
        // Mostly in order.
        let i = if !self.ops.events_only && self.rng.chance(20) { self.rng.below(self.events.len()) } else { 0 };
        let event = self.events.remove(i).unwrap();
        // A rename is at times reported again, long after.
        if matches!(event, Event::Renamed(..)) && self.late.chance(10) {
            self.events.push_back(event.clone());
        }
        self.log.push(format!("event: {event:?}"));
        self.arm_race(match &event {
            Event::Renamed(_, to) => Some(to.clone()),
            Event::Deleted(_) => None,
            Event::Upload(rel) | Event::Came(rel) => Some(rel.clone()),
        });
        match event {
            Event::Renamed(from, to) => {
                let (f, t) = (self.abs(&from), self.abs(&to));
                let step = record_rename(&self.db, &*self.fs, &self.root, &f, &t).unwrap_or(RenameStep::StageBoth);
                match step {
                    RenameStep::Done => {}
                    RenameStep::StageTarget => self.upload_event(&to),
                    RenameStep::StageBoth => {
                        self.delete_event(&from);
                        self.upload_event(&to);
                    }
                }
            }
            Event::Deleted(rel) => self.delete_event(&rel),
            Event::Upload(rel) => self.upload_event(&rel),
            Event::Came(rel) => self.upload_event(&rel),
        }
        self.end_race();
    }

    fn delete_event(&mut self, rel: &str) {
        let _ = stage_delete(&self.db, &*self.fs, &self.removes, &self.root, &self.abs(rel));
    }

    fn upload_event(&mut self, rel: &str) {
        let path = self.abs(rel);
        if path.is_dir() {
            let _ = stage_dir_created_with(&self.db, &*self.fs, &self.root, &path);
        } else if path.exists() {
            let _ = stage_upload_with(&self.db, &*self.fs, &self.root, &path);
        }
    }

    /// "Free up space" on the whole folder; returns what it freed. Only a
    /// placeholder can become online-only.
    fn free_up(&self) -> Vec<Vec<u8>> {
        self.fs.freed.lock().unwrap().clear();
        moves::free_up_with(&self.db, &*self.fs, &self.base, |_, _| Ok(()));
        std::mem::take(&mut *self.fs.freed.lock().unwrap())
    }

    fn walk(&mut self) {
        self.log.push("walk".into());
        self.arm_race(None);
        reconcile_local_with(&self.db, &*self.fs, &self.root).unwrap();
        self.end_race();
    }

    /// What the user, the watcher and the context menu do while the client
    /// waits for an answer.
    fn in_between(&mut self) {
        if !self.ops.in_flight || !self.flight.chance(25) {
            return;
        }
        for _ in 0..1 + self.flight.below(4) {
            if self.users > 0 && self.flight.chance(50) {
                self.users -= 1;
                self.log.push("  in flight:".into());
                self.user_op(self.ops);
            } else {
                self.deliver();
            }
        }
        if (self.loose || self.ops.events_only) && self.flight.chance(10) {
            self.log.push("  free up".into());
            self.free_up();
        }
    }

    /// The user deletes or renames the very file whose upload is on its way,
    /// and the watcher reports it before the answer comes.
    fn meddle(&mut self, rel: &str) {
        // A file in a folder without a row is one a walk does not see vanish.
        let seen = rel.rsplit_once('/').is_none_or(|(dir, _)| {
            dir.is_empty() || self.db.get_file("root-1", dir).unwrap().is_some()
        });
        if !self.ops.in_flight || !seen || !self.intended.contains_key(rel) || !self.abs(rel).is_file() || !self.race.chance(20) {
            return;
        }
        match self.free().filter(|_| self.race.chance(50)) {
            Some(to) => {
                self.log.push(format!("  in flight: user: rename {rel} {to}"));
                self.rename(rel, &to);
                self.renamed(rel, &to);
            }
            None => {
                self.log.push(format!("  in flight: user: delete {rel}"));
                self.discard(rel);
                self.intended.remove(rel);
                self.events.push_back(Event::Deleted(rel.to_string()));
            }
        }
        // Mostly reported at once; the file may still be on its way.
        for _ in 0..self.race.below(3) {
            self.deliver();
        }
    }

    /// Await `request`, with [`Case::in_between`] before each answer.
    async fn while_asked<T>(&mut self, request: impl std::future::Future<Output = T>) -> T {
        let mut requests = self.requests.take().unwrap();
        tokio::pin!(request);
        let answer = loop {
            tokio::select! {
                biased;
                Some(go) = requests.recv() => {
                    self.in_between();
                    let _ = go.send(());
                }
                answer = &mut request => break answer,
            }
        };
        self.requests = Some(requests);
        answer
    }

    async fn resolve(&mut self) {
        self.log.push("resolve".into());
        let fs = self.fs.clone() as Arc<dyn LocalFs>;
        let (db, api, root) = (self.db.clone(), self.api.clone(), self.root.clone());
        // Not with requests in flight: the user acts between those anyway.
        if !self.ops.in_flight {
            self.arm_race(None);
        }
        let walk = self.while_asked(async move { resolve_disappeared_for_root(&db, &fs, &api, &root).await }).await.unwrap();
        if !self.ops.in_flight {
            self.end_race();
        }
        if walk {
            self.walk();
        }
    }

    /// `process_uploads`, with the transfer itself stood in for.
    async fn upload(&mut self) {
        self.log.push("upload".into());
        let mut batch = self.db.list_pending_batch("root-1", 100).unwrap();
        moves::prepare_upload_batch(&self.db, &*self.fs, &self.root, &mut batch);
        let held = moves::held_paths(&self.db, "root-1").unwrap();
        batch.retain(|f| !moves::is_held(&held, &f.path));
        batch.retain(|f| !skip_linked_rel(&self.db, &*self.fs, "root-1", &self.base, &f.path).unwrap());
        // Uploads and deletions run next to each other: any order.
        if self.ops.replace_folder {
            for i in (1..batch.len()).rev() {
                batch.swap(i, self.flight.below(i + 1));
            }
        }
        let mut folders = Vec::new();
        for file in batch {
            // As `upload_one` does it.
            if !file.is_dir && file.sync_status != SyncStatus::PendingDelete && moves::now_held(&self.db, "root-1", &file.path) {
                continue;
            }
            let path = self.abs(&file.path);
            if file.sync_status == SyncStatus::PendingDelete || !path.exists() {
                // After the rest, with nothing sent meanwhile.
                if file.is_dir {
                    folders.push(file);
                    continue;
                }
                if !moves::may_delete(&self.db, &*self.fs, &self.root, &file) {
                    self.db.set_status("root-1", &file.path, SyncStatus::Disappeared).unwrap();
                    continue;
                }
                let (p, v) = (&file.path, file.server_version);
                let sent = moves::in_flight(&self.db, "root-1", &file.path, file.file_identity.clone());
                let (api, asked) = (self.api.clone(), p.clone());
                let answer = self.while_asked(async move {
                    let asked = &asked;
                    api.call(|snap| async move { snap.delete_file("srv-1", asked, v, false).await }).await
                }).await;
                match answer {
                    Ok(_) => moves::forget_deleted(&self.db, &self.root, &file.path, &sent).unwrap(),
                    Err(e) => self.log.push(format!("delete {p} failed: {e}")),
                }
                continue;
            }
            if file.is_dir {
                let sent = moves::in_flight(&self.db, "root-1", &file.path, self.fs.identity(&path).ok());
                let id = {
                    let mut s = self.server.lock().unwrap();
                    match s.live(&file.path) {
                        Some(i) => s.rows[i].id.clone(),
                        None => s.insert(&file.path, &[], true, 0),
                    }
                };
                self.in_between();
                if let Some(now) = moves::record_upload(&self.db, "root-1", &file.path, &sent, &[], 0).unwrap() {
                    self.db.set_server_file_id("root-1", &now.path, &id).unwrap();
                }
                continue;
            }
            let meta = path.metadata().unwrap();
            let mtime = meta.modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
            if !upload_is_settled(file.size, file.mtime, meta.len() as i64, mtime) {
                self.db.set_staged_metadata("root-1", &file.path, meta.len() as i64, mtime).unwrap();
                continue;
            }
            let content = std::fs::read(&path).unwrap();
            let hash = blake3::hash(&content).as_bytes().to_vec();
            if file.server_hash.as_deref() == Some(hash.as_slice()) {
                self.db.set_synced("root-1", &file.path, &hash).unwrap();
                continue;
            }
            let sent = moves::in_flight(&self.db, "root-1", &file.path, self.fs.identity(&path).ok());
            let identity = self.fs.identity(&path).ok();
            if let Some(act) = self.slow.take() {
                act(self);
                while !self.events.is_empty() {
                    self.deliver();
                }
            }
            moves::upload_starts(&self.db, "root-1", &file.path, &hash);
            // The user goes on before the server has stored anything.
            if self.ops.in_flight && self.lag.chance(15) {
                self.log.push(format!("  slow upload of {}", file.path));
                self.meddle(&file.path);
                if self.ops.replace_folder && self.users > 0 && self.lag.chance(50) && self.replace_folder() {
                    self.users -= 1;
                    for _ in 0..self.lag.below(4) {
                        self.deliver();
                    }
                }
                self.in_between();
            }
            let outcome = {
                let mut s = self.server.lock().unwrap();
                s.calls.push(format!("PUT {} {} If-Match {}", file.path, String::from_utf8_lossy(&content), file.server_version));
                s.upload(&file.path, &content, file.server_version)
            };
            if std::mem::take(&mut self.unanswered) {
                self.log.push(format!("  no answer for {}", file.path));
                continue;
            }
            self.in_between();
            self.meddle(&file.path);
            if outcome.is_ok() && !(path.is_file() && self.fs.identity(&path).ok() == identity) {
                self.raced.push(content.clone());
            }
            // The file the answer is about, wherever it is now.
            let at = |case: &Case, rel: &str| {
                let path = case.abs(rel);
                (path.is_file() && case.fs.identity(&path).ok() == identity).then_some(path)
            };
            match outcome {
                Ok(version) => {
                    let now = moves::record_upload(&self.db, "root-1", &file.path, &sent, &hash, version).unwrap();
                    // A placeholder keeps the path it stores; only a plain
                    // file becomes one with this path.
                    if let Some((now, path)) = now.and_then(|now| at(self, &now.path).map(|p| (now, p))) {
                        if self.fs.placeholder_path(&path).is_none() {
                            let online = self.fs.is_dehydrated(&path);
                            self.fs.placeholder(&path, &file.path, online);
                        }
                        // As `upload_one` does it.
                        moves::mark_synced(&self.db, &*self.fs, "root-1", &path, &now.path).unwrap();
                    }
                }
                Err((version, server_hash)) => {
                    let still = moves::arrived_at(&self.db, "root-1", &file.path, &sent).unwrap()
                        == Some(file.path.clone());
                    if still && server_hash == hex::encode(&hash) {
                        self.db.set_synced_with_version("root-1", &file.path, &hash, version).unwrap();
                    } else if moves::own_upload(&self.db, "root-1", &file.path, &server_hash, version).unwrap() {
                        self.log.push(format!("  own content at {}, sending again", file.path));
                    } else {
                        moves::upload_refused(&self.db, "root-1", &file.path, &hash);
                        self.log.push(format!("CONFLICT uploading {} (server at {version})", file.path));
                    }
                }
            }
        }
        folders.sort_by_key(|f| f.path.matches('/').count());
        for folder in folders {
            if self.db.get_file("root-1", &folder.path).unwrap().is_none() {
                continue;
            }
            if !moves::may_delete(&self.db, &*self.fs, &self.root, &folder) {
                self.db.set_status("root-1", &folder.path, SyncStatus::Disappeared).unwrap();
                continue;
            }
            let (db, api, root) = (self.db.clone(), self.api.clone(), self.root.clone());
            let row = folder.clone();
            if let Err(e) = self.while_asked(async move { moves::delete_folder(&db, &api, &root, &row, &tokio::sync::Semaphore::new(1)).await }).await {
                self.log.push(format!("delete {} failed: {e}", folder.path));
            }
        }
    }

    /// `process_downloads`, without the download of live entries.
    async fn pull(&mut self) {
        if moves::has_remote_work(&self.db, "root-1") {
            return;
        }
        self.log.push("pull".into());
        for path in std::mem::take(&mut self.retry) {
            let found = {
                let s = self.server.lock().unwrap();
                s.live(&path).map(|i| entry_of(&s.rows[i]))
            };
            match found.map(|entry| self.apply_live(&entry)) {
                Some(Applied::Later | Applied::Outdated) => self.retry.push(path),
                Some(Applied::Done) | None => {}
            }
        }
        let page_size = 1 + self.rng.below(4);
        let mut taken = Taken::default();
        loop {
            let upto;
            let (changes, events): (Vec<ServerFileEntry>, Vec<PrefixMoveEvent>) = {
                let s = self.server.lock().unwrap();
                let mut seqs: Vec<i64> = s.rows.iter().map(|r| r.seq).chain(s.events.iter().map(|e| e.2))
                    .filter(|seq| *seq > self.cursor).collect();
                seqs.sort_unstable();
                seqs.truncate(page_size);
                let Some(&last) = seqs.last() else { break };
                let within = |seq: i64| seq > self.cursor && seq <= last;
                let mut rows: Vec<&Row> = s.rows.iter().filter(|r| within(r.seq)).collect();
                rows.sort_by_key(|r| r.seq);
                let changes = rows.iter().map(|r| entry_of(r)).collect();
                let events = s.events.iter().filter(|e| within(e.2))
                    .map(|e| PrefixMoveEvent { old_prefix: e.0.clone(), new_prefix: e.1.clone(), seq: e.2 })
                    .collect();
                upto = last;
                (changes, events)
            };
            // As `process_downloads_paged` does it: a page that a local move
            // overtakes is left alone and the cursor stays.
            self.meanwhile();
            if !another_page(&self.db, "root-1") {
                return;
            }
            let mut plan = merge_prefix_moves(
                detect_renames(&self.db.list_server_file_ids("root-1").unwrap(), &changes), &events);
            plan.forget_where(|old, new| refuses_rename(&self.db, &*self.fs, &self.root, old, new));
            let matcher = IgnoreMatcher::from_patterns("");
            for (i, (old, new)) in plan.renames.iter().enumerate() {
                self.meanwhile();
                if !another_page(&self.db, "root-1") {
                    return;
                }
                let prefix = events.iter().any(|m| m.old_prefix == *old && m.new_prefix == *new);
                let applied = mirror_server_rename(
                    &self.db, &*self.fs, &self.root, &matcher, (old, new), earlier_in_page(&plan.renames, i), prefix, true, |_| {});
                if applied.is_none() && !another_page(&self.db, "root-1") {
                    return;
                }
            }
            taken.note(&self.db, "root-1", &changes, &events).unwrap();
            for entry in &changes {
                if settled_by_rename(&self.db, "root-1", &plan, entry) {
                    continue;
                }
                self.meanwhile();
                if !another_page(&self.db, "root-1") {
                    return;
                }
                if entry.is_deleted {
                    apply_tombstone(&self.db, "root-1", entry, Some(&taken)).unwrap();
                } else if !entry.is_dir {
                    match self.apply_live(entry) {
                        Applied::Done => {}
                        Applied::Later => self.retry.push(entry.path.clone()),
                        Applied::Outdated => return,
                    }
                } else {
                    self.db.set_server_file_id("root-1", &entry.path, &entry.id).unwrap();
                }
            }
            if !another_page(&self.db, "root-1") {
                return;
            }
            self.cursor = upto;
            settle_move_echoes(&self.db, "root-1", &events);
            // As `process_downloads_paged` does it: the last page is settled,
            // one that found a local move with more to come is not.
            let more = {
                let s = self.server.lock().unwrap();
                s.rows.iter().map(|r| r.seq).chain(s.events.iter().map(|e| e.2)).any(|seq| seq > self.cursor)
            };
            if !more {
                break;
            }
            if !another_page(&self.db, "root-1") {
                return;
            }
        }
        self.meanwhile();
        let (db, api, removes, root) = (self.db.clone(), self.api.clone(), self.removes.clone(), self.root.clone());
        let fs = self.fs.clone();
        self.while_asked(async move { settle_incoming_deletes(&db, &*fs, &api, &removes, &root).await }).await.unwrap();
    }

    /// `apply_server_change` for a file, up to where it would transfer bytes:
    /// with nobody else writing, a conflict or a download over a local file is
    /// a fault.
    fn apply_live(&mut self, entry: &ServerFileEntry) -> Applied {
        if moves::is_parked(&entry.path) {
            return Applied::Done;
        }
        if skip_linked_rel(&self.db, &*self.fs, "root-1", &self.base, &entry.path).unwrap() {
            return Applied::Done;
        }
        self.db.unstage_incoming_delete("root-1", &entry.path, false).unwrap();
        let path = self.abs(&entry.path);
        if path.is_file() && !may_apply_over(&self.db, &*self.fs, &self.root, &path, &entry.path).unwrap() {
            return Applied::Later;
        }
        let row = self.db.get_file("root-1", &entry.path).unwrap();
        if row.as_ref().is_some_and(|r| r.sync_status == SyncStatus::Conflict) {
            return Applied::Done;
        }
        if take_unchanged_content(&self.db, &*self.fs, "root-1", entry, &path).unwrap() {
            self.db.set_server_file_id("root-1", &entry.path, &entry.id).unwrap();
            return Applied::Done;
        }
        // A file that is not there is created, as a placeholder.
        let content = {
            let s = self.server.lock().unwrap();
            s.live(&entry.path).map(|i| s.rows[i].content.clone())
        };
        let written = write_gated(&self.db, &*self.fs, &self.root, &path, &entry.path, || {
            if !path.exists() && row.is_none() {
                let Some(content) = &content else { return Ok(()) };
                self.log.push(format!("  pull creates {}", entry.path));
                std::fs::create_dir_all(path.parent().unwrap())?;
                std::fs::write(&path, content)?;
                self.fs.placeholder(&path, &entry.path, true);
                let version = entry.server_version.unwrap_or(-1);
                let hash = blake3::hash(content);
                self.db.upsert_synced_with_version("root-1", &entry.path, entry.size, 0, hash.as_bytes(), version)?;
                self.db.set_file_identity("root-1", &entry.path, &self.fs.identity(&path)?)?;
            }
            Ok(())
        });
        match written {
            Ok(()) => {}
            Err(e) if e.is::<PageOutdated>() => return Applied::Outdated,
            Err(_) => return Applied::Later,
        }
        self.db.set_server_file_id("root-1", &entry.path, &entry.id).unwrap();
        if !path.is_file() {
            return Applied::Done;
        }
        let local = (!self.fs.is_dehydrated(&path)).then(|| hex_hash(&std::fs::read(&path).unwrap()));
        if local == entry.content_hash {
            if let Some(version) = entry.server_version {
                self.db.set_server_version("root-1", &entry.path, version).unwrap();
            }
        } else if local.is_some() && self.others {
            self.apply_changed(entry, &path, local.as_deref());
        } else if local.is_some() {
            self.faults.push(format!("pull would treat {} as changed on the server", entry.path));
        }
        if local.is_none() && self.others {
            let hash = hex::decode(entry.content_hash.as_deref().unwrap()).unwrap();
            self.db.upsert_synced_with_version("root-1", &entry.path, entry.size, 0, &hash, entry.server_version.unwrap()).unwrap();
        }
        Applied::Done
    }

    /// The rest of `apply_server_change` for a changed file with local bytes:
    /// a conflict for an edited one, a download over any other.
    fn apply_changed(&mut self, entry: &ServerFileEntry, path: &std::path::Path, local: Option<&str>) {
        let local = hex::decode(local.unwrap()).unwrap();
        let content = {
            let s = self.server.lock().unwrap();
            s.rows[s.live(&entry.path).unwrap()].content.clone()
        };
        let change = local_change_of(&self.db, "root-1", &entry.path, Some(&local)).unwrap();
        let winner = StagedDownload::staged_for_test(path, &content);
        let persist = |hash: &[u8], size: i64| {
            let version = entry.server_version.unwrap();
            self.db.upsert_synced_with_version("root-1", &entry.path, size, 0, hash, version)
        };
        if change == LocalChange::Modified {
            self.log.push(format!("  pull: conflict at {}", entry.path));
            materialise_conflict(&self.db, "root-1", &entry.path, path, winner, None, persist, |_| {}).unwrap();
        } else {
            self.log.push(format!("  pull downloads {}", entry.path));
            winner.publish(path).unwrap();
            persist(blake3::hash(&content).as_bytes(), content.len() as i64).unwrap();
        }
        self.db.set_file_identity("root-1", &entry.path, &self.fs.identity(path).unwrap()).unwrap();
        self.fs.note_marked(&crate::identity::read(path).unwrap(), path);
    }

    /// Another client deletes or changes a file while the user has written to
    /// it, keeping size and time or not, or has left it alone. What the user
    /// wrote stays; what was left alone follows the server.
    async fn another_client(&mut self) -> Result<(), Failure> {
        self.others = true;
        self.fs.race.lock().unwrap().take();
        let Some(rel) = self.keep.pick(&self.files()) else { return Ok(()) };
        let path = self.abs(&rel);
        let edit = self.keep.below(3);
        let delete = self.keep.chance(50);
        let identity = self.fs.identity(&path).unwrap();
        let online = self.fs.dehydrated.lock().unwrap().contains(&identity);
        let mut content = self.intended[&rel].clone();
        if edit > 0 {
            // Opening it hydrates it.
            self.fs.dehydrated.lock().unwrap().remove(&identity);
            let time = path.metadata().unwrap().modified().unwrap();
            if edit == 1 {
                content.fill(b'~');
                std::fs::write(&path, &content).unwrap();
                std::fs::File::options().write(true).open(&path).unwrap().set_modified(time).unwrap();
            } else {
                content.extend_from_slice(b" and more");
                self.write(&rel, &content);
            }
        }
        let theirs = b"written by another client".to_vec();
        {
            let mut s = self.server.lock().unwrap();
            let Some(i) = s.live(&rel) else { return Ok(()) };
            let seq = s.next();
            let row = &mut s.rows[i];
            row.seq = seq;
            row.version += 1;
            if delete {
                row.deleted = true;
            } else {
                row.content = theirs.clone();
            }
        }
        self.log.push(format!("another client {} {rel}, the user's edit: {edit}", if delete { "deletes" } else { "changes" }));
        // The pull may come before anyone has noticed the edit.
        let mut walk_first = self.keep.chance(50);
        for _ in 0..8 {
            if walk_first {
                self.walk();
            }
            walk_first = true;
            self.pull().await;
            self.resolve().await;
            self.upload().await;
        }
        let disk = self.disk();
        let on_server: Vec<Vec<u8>> = self.server.lock().unwrap().rows.iter()
            .filter(|r| !r.deleted && !r.is_dir).map(|r| r.content.clone()).collect();
        if edit > 0 {
            if !disk.values().any(|c| *c == content) {
                return Err(format!("the edit of {rel} is gone"));
            }
            if delete && !on_server.contains(&content) {
                return Err(format!("the edit of the deleted {rel} never reached the server"));
            }
        } else if delete && path.exists() {
            return Err(format!("{rel} is still there"));
        } else if !delete && !online && disk.get(&rel) != Some(&theirs) {
            return Err(format!("{rel} has not got the server's content"));
        }
        Ok(())
    }

    /// Another client deletes a folder and puts another one at its name, a
    /// renamed one or new files under the old names, while the user may have
    /// written to a file in the old one unnoticed. The end here is what the
    /// server has, and no copy of the user's edit is lost.
    async fn another_client_replaces_a_folder(&mut self) -> Result<(), Failure> {
        // No races: the replacement is the only thing that happens.
        self.others = true;
        for _ in 0..3 {
            self.walk();
            self.resolve().await;
            self.upload().await;
            self.pull().await;
        }
        let folders: Vec<&str> = FOLDERS.iter().copied()
            .filter(|d| self.db.get_file("root-1", d).unwrap().is_some() && self.files().iter().any(|k| under(k, d)))
            .collect();
        let Some(to) = self.keep.pick(&folders) else { return Ok(()) };
        let apart: Vec<&str> = folders.iter().copied().filter(|d| !under(d, to) && !under(to, d)).collect();
        let from = self.keep.pick(&apart).filter(|_| self.keep.chance(60));
        let old: Vec<String> = self.files().into_iter().filter(|k| under(k, to)).collect();
        let edited = self.keep.pick(&old).filter(|_| self.keep.chance(50)).map(|rel| {
            let identity = self.fs.identity(&self.abs(&rel)).unwrap();
            self.fs.dehydrated.lock().unwrap().remove(&identity);
            let content = format!("edited {rel}").into_bytes();
            self.write(&rel, &content);
            content
        });
        {
            let mut s = self.server.lock().unwrap();
            s.delete(to, None);
            match from {
                Some(from) => {
                    s.move_entry(from, to, None);
                }
                None => {
                    for rel in &old {
                        s.insert(rel, format!("theirs {rel}").as_bytes(), false, 1);
                    }
                }
            }
        }
        self.log.push(format!("another client replaces {to} by {from:?}, the user's edit: {}", edited.is_some()));
        let theirs: BTreeMap<String, Vec<u8>> = self.server.lock().unwrap().rows.iter()
            .filter(|r| !r.deleted && !r.is_dir).map(|r| (r.path.clone(), r.content.clone())).collect();
        let mut walk_first = self.keep.chance(50);
        for _ in 0..10 {
            if walk_first {
                self.walk();
            }
            walk_first = true;
            self.pull().await;
            self.resolve().await;
            self.upload().await;
        }
        let disk = self.disk();
        if let Some(edit) = edited.filter(|e| !disk.values().any(|c| c == e)) {
            return Err(format!("the edit {} is gone", String::from_utf8_lossy(&edit)));
        }
        let s = self.server.lock().unwrap();
        for (rel, content) in &theirs {
            if !s.rows.iter().any(|r| !r.deleted && r.content == *content) {
                return Err(format!("the server lost {rel}"));
            }
            // An online-only file at the path fetches it when opened.
            let path = self.abs(rel);
            if !disk.values().any(|c| c == content) && !(path.is_file() && self.fs.is_dehydrated(&path)) {
                return Err(format!("{rel} never arrived"));
            }
        }
        Ok(())
    }

    /// A folder is renamed and a link left at its old name, to it or out of
    /// the sync folder, while the client is not running or is. It ends as a
    /// plain rename, here and on the server.
    #[cfg(unix)]
    async fn a_folder_renamed_behind_a_link(&mut self) -> Result<(), Failure> {
        self.others = true;
        for _ in 0..3 {
            self.walk();
            self.resolve().await;
            self.upload().await;
            self.pull().await;
        }
        let folders: Vec<&str> = FOLDERS.iter().copied()
            .filter(|d| self.db.get_file("root-1", d).unwrap().is_some() && self.files().iter().any(|k| under(k, d)))
            .collect();
        let Some(from) = self.keep.pick(&folders) else { return Ok(()) };
        // Sorting before the old name or after it.
        let to = if self.keep.chance(50) { "/0moved" } else { "/zmoved" };
        let inside: Vec<String> = self.files().into_iter().filter(|k| under(k, from)).collect();
        for rel in &inside {
            if self.keep.chance(50) {
                let identity = self.fs.identity(&self.abs(rel)).unwrap();
                self.fs.dehydrated.lock().unwrap().insert(identity);
            }
        }
        std::fs::rename(self.abs(from), self.abs(to)).unwrap();
        for rel in &inside {
            let content = self.intended.remove(rel).unwrap();
            self.intended.insert(format!("{to}{}", &rel[from.len()..]), content);
        }
        let outside = self.keep.chance(30);
        let target = if outside { self.deleted.path().to_path_buf() } else { self.abs(to) };
        std::os::unix::fs::symlink(target, self.abs(from)).unwrap();
        let running = self.keep.chance(50);
        self.log.push(format!("user: rename folder {from} {to}, link outside: {outside}, running: {running}"));
        if running {
            self.renamed(from, to);
            self.events.insert(self.keep.below(self.events.len() + 1), Event::Came(from.into()));
        }
        for round in 0..10 {
            while !self.events.is_empty() && self.keep.chance(70) {
                self.deliver();
            }
            if round > 0 || !running {
                self.walk();
            }
            self.resolve().await;
            self.upload().await;
            self.pull().await;
        }
        let disk = self.disk();
        let s = self.server.lock().unwrap();
        for (rel, content) in &self.intended {
            if disk.get(rel) != Some(content) {
                return Err(format!("{rel} on disk is {:?}", disk.get(rel)));
            }
            if !s.live(rel).is_some_and(|i| s.rows[i].content == *content) {
                return Err(format!("the server has not got {rel}"));
            }
        }
        if let Some(left) = s.rows.iter().find(|r| !r.deleted && under(&r.path, from)) {
            return Err(format!("the server still has {}", left.path));
        }
        Ok(())
    }

    /// The user and the watcher do not wait for a page to be applied.
    fn meanwhile(&mut self) {
        if !self.rng.chance(15) {
            return;
        }
        for _ in 0..1 + self.rng.below(4) {
            if self.users > 0 && self.rng.chance(50) {
                self.users -= 1;
                self.user_op(self.ops);
            } else if self.ops.events_only || self.rng.chance(90) {
                self.deliver();
            } else {
                self.walk();
            }
        }
    }

    fn disk(&self) -> BTreeMap<String, Vec<u8>> {
        walkdir::WalkDir::new(&self.base)
            .into_iter()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_file())
            .map(|e| {
                let rel = e.path().strip_prefix(&self.base).unwrap().to_string_lossy().replace('\\', "/");
                (format!("/{rel}"), std::fs::read(e.path()).unwrap())
            })
            .collect()
    }

    /// Every content the user has is still on disk, and every online-only file
    /// can be fetched. Takes over the paths the client chose.
    fn check_kept(&mut self) -> Result<(), Failure> {
        let disk = self.disk();
        for (rel, content) in &self.intended {
            if !disk.values().any(|c| c == content) {
                return Err(format!("content {} of {rel} is gone from disk", String::from_utf8_lossy(content)));
            }
        }
        let s = self.server.lock().unwrap();
        for (rel, content) in &disk {
            if self.fs.is_dehydrated(&self.abs(rel)) && !s.rows.iter().any(|r| !r.deleted && r.content == *content) {
                return Err(format!("content {} of online-only {rel} is gone", String::from_utf8_lossy(content)));
            }
        }
        drop(s);
        self.intended = disk;
        Ok(())
    }

    fn check_step(&mut self) -> Result<(), Failure> {
        if self.loose {
            return self.check_kept();
        }
        if let Some(fault) = self.faults.first() {
            return Err(fault.clone());
        }
        self.check_nothing_lost()
    }

    /// Holds after every step: nothing the user still has is only in a place
    /// that is gone.
    fn check_nothing_lost(&self) -> Result<(), Failure> {
        let disk = self.disk();
        let s = self.server.lock().unwrap();
        for (rel, content) in &self.intended {
            if disk.get(rel) != Some(content) {
                return Err(format!("{rel} on disk is {:?}", disk.get(rel).map(|c| String::from_utf8_lossy(c))));
            }
            if self.fs.is_dehydrated(&self.abs(rel)) && !s.rows.iter().any(|r| !r.deleted && r.content == *content) {
                return Err(format!("content {} of online-only {rel} is gone", String::from_utf8_lossy(content)));
            }
        }
        Ok(())
    }

    fn state(&self) -> (Vec<(String, SyncStatus, i64)>, i64, usize) {
        let mut rows: Vec<_> = self.db.list_all_files("root-1").unwrap()
            .into_iter().map(|r| (r.path, r.sync_status, r.server_version)).collect();
        rows.sort_by(|a, b| a.0.cmp(&b.0));
        (rows, self.server.lock().unwrap().seq, self.db.list_moves("root-1").unwrap().len())
    }

    /// One file is one row the server has.
    fn check_one_row_per_file(&self) -> Result<(), Failure> {
        let mut seen = BTreeMap::new();
        for row in self.db.list_all_files("root-1").unwrap() {
            let known = row.server_version >= 0 || row.server_hash.is_some()
                || (row.is_dir && row.sync_status != SyncStatus::Pending);
            // Kept by a copy the server holds of a file that has moved on.
            if self.left_open(&row.path, &row.sync_status) {
                continue;
            }
            // By events alone a row whose own file is not at its path may wait
            // for a walk.
            if self.ops.events_only && self.fs.identity(&self.abs(&row.path)).ok() != row.file_identity {
                continue;
            }
            let Some(identity) = row.file_identity.filter(|_| known) else { continue };
            if let Some(other) = seen.insert(identity, row.path.clone()) {
                return Err(format!("rows {other} and {} name one file", row.path));
            }
        }
        Ok(())
    }

    /// Deleted or renamed during its upload: the server has it where the user
    /// has it, and nowhere else.
    fn check_no_copy_left(&self) -> Result<(), Failure> {
        let server: BTreeMap<String, Vec<u8>> = self.server.lock().unwrap().rows.iter()
            .filter(|r| !r.deleted && !r.is_dir)
            .map(|r| (r.path.clone(), r.content.clone()))
            .collect();
        for content in &self.raced {
            let at = |m: &BTreeMap<String, Vec<u8>>| -> Vec<String> {
                m.iter().filter(|(_, c)| *c == content).map(|(p, _)| p.clone()).collect()
            };
            if at(&server).iter().any(|p| !at(&self.intended).contains(p)) {
                return Err(format!(
                    "the server keeps {} at {:?}, the user has it at {:?}",
                    String::from_utf8_lossy(content), at(&server), at(&self.intended),
                ));
            }
        }
        Ok(())
    }

    /// A row without a file that may stay, by the server's copy of it.
    fn left_open(&self, path: &str, status: &SyncStatus) -> bool {
        *status == SyncStatus::Disappeared
            && !self.abs(path).exists()
            && (self.ops.in_flight || (self.struck && self.legacy.iter().any(|p| p == path)))
    }

    /// With `SIM_STRICT=1`, for one device: no conflict, and every name has
    /// what the user last had there, here and on the server.
    fn check_strict(&self) -> Result<(), Failure> {
        if std::env::var_os("SIM_STRICT").is_none() || self.others {
            return Ok(());
        }
        if let Some(line) = self.log.iter().find(|line| line.starts_with("CONFLICT")) {
            return Err(format!("strict: {line}"));
        }
        let server: BTreeMap<String, Vec<u8>> = self.server.lock().unwrap().rows.iter()
            .filter(|r| !r.deleted && !r.is_dir)
            .map(|r| (r.path.clone(), r.content.clone()))
            .collect();
        let disk = self.disk();
        for (side, have) in [("disk", &disk), ("server", &server)] {
            for (path, content) in &self.intended {
                if have.get(path).is_some_and(|c| c != content) {
                    return Err(format!("strict: wrong content at {path} on the {side}"));
                }
            }
        }
        Ok(())
    }

    fn check_end(&mut self) -> Result<(), Failure> {
        self.check_step()?;
        self.check_strict()?;
        let text = |m: &BTreeMap<String, Vec<u8>>| {
            m.iter().map(|(k, v)| format!("{k}={}", String::from_utf8_lossy(v))).collect::<Vec<_>>().join(" ")
        };
        let disk = self.disk();
        self.check_one_row_per_file()?;
        self.check_no_copy_left()?;
        if self.ops.events_only && std::env::var_os("SIM_COMPLETE").is_none() {
            return self.check_openable(&disk);
        }
        if !self.loose && disk != self.intended {
            return Err(format!("disk has {} / user made {}", text(&disk), text(&self.intended)));
        }
        let server: BTreeMap<String, Vec<u8>> = self.server.lock().unwrap().rows.iter()
            .filter(|r| !r.deleted && !r.is_dir)
            .map(|r| (r.path.clone(), r.content.clone()))
            .collect();
        if self.loose {
            if let Some((rel, _)) = self.intended.iter().find(|(_, c)| !server.values().any(|s| s == *c)) {
                return Err(format!("{rel} never reached the server: {}", text(&server)));
            }
        } else if server.iter().any(|(p, c)| {
            self.intended.get(p) != Some(c) && !self.left_open(p, &SyncStatus::Disappeared)
        }) || self.intended.iter().any(|(p, c)| server.get(p) != Some(c)) {
            return Err(format!("server has {} / user made {}", text(&server), text(&self.intended)));
        }
        self.check_openable(&disk)?;
        if let Some(rel) = disk.keys().find(|rel| self.db.get_file("root-1", rel).unwrap().is_none()) {
            return Err(format!("{rel} is on disk without a row"));
        }
        let (rows, _, moves) = self.state();
        let open: Vec<_> = rows.iter()
            .filter(|r| r.1 != SyncStatus::Synced || !self.abs(&r.0).exists())
            // With requests in flight, a copy the server keeps of a file that
            // has moved on may stay on the books: left over, not lost.
            .filter(|r| !self.left_open(&r.0, &r.1))
            .collect();
        if !open.is_empty() || moves > 0 {
            return Err(format!("rows left open {open:?}, {moves} journal entries"));
        }
        Ok(())
    }

    /// Every online-only file opens as itself, and so does every file that
    /// "free up space" then makes online-only, the client's and Explorer's.
    fn check_openable(&mut self, disk: &BTreeMap<String, Vec<u8>>) -> Result<(), Failure> {
        for (rel, content) in disk {
            if self.fs.is_dehydrated(&self.abs(rel)) && self.resolve_online(rel)? != *content {
                return Err(format!("online-only {rel} would open with another file's content"));
            }
        }
        // Freed up now, by Explorer and without a word to the client, every
        // file in sync still has to open as itself.
        // The same after the client's own "free up space".
        let freed = self.free_up();
        let opened: Result<(), Failure> = disk.iter().try_for_each(|(rel, content)| {
            if self.fs.is_dehydrated(&self.abs(rel)) && self.resolve_online(rel)? != *content {
                return Err(format!("{rel} freed up would open with another file's content"));
            }
            Ok(())
        });
        for identity in &freed {
            self.fs.dehydrated.lock().unwrap().remove(identity);
        }
        opened?;
        // And Explorer's, which asks nobody.
        for (rel, content) in disk {
            // Windows takes a file for in sync only until it is written to.
            let meta = self.abs(rel).metadata().unwrap();
            let mtime = meta.modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
            let synced = self.db.get_file("root-1", rel).unwrap().is_some_and(|r| {
                r.sync_status == SyncStatus::Synced && (r.size == meta.len() as i64 && r.mtime == mtime || r.mtime == 0)
            });
            let identity = self.fs.identity(&self.abs(rel)).unwrap();
            if synced && self.fs.placeholder_path(&self.abs(rel)).is_some()
                && self.fs.dehydrated.lock().unwrap().insert(identity.clone())
            {
                let opened = self.resolve_online(rel);
                self.fs.dehydrated.lock().unwrap().remove(&identity);
                if opened? != *content {
                    return Err(format!("{rel} freed up would open with another file's content"));
                }
            }
        }
        Ok(())
    }

    fn start(&mut self) {
        moves::claim_online_only(&self.db, &*self.fs, &self.root).unwrap();
        // What happened before is reported by nobody: the walk at startup.
        if self.ops.events_only {
            self.events.clear();
            self.walk();
        }
    }

    async fn run(&mut self, ops: Ops) -> Result<(), Failure> {
        self.users = 1 + self.rng.below(5);
        // What the user does before the client's first step happens while it is
        // not running; it starts by claiming the online-only files.
        let mut started = false;
        for _ in 0..40 {
            let step = self.rng.below(12);
            if !started && (3..=9).contains(&step) {
                started = true;
                self.start();
            }
            match step {
                0..=2 if self.users > 0 => {
                    self.users -= 1;
                    self.user_op(ops);
                }
                3..=5 => self.deliver(),
                6 => self.resolve().await,
                7 => self.upload().await,
                8 => self.pull().await,
                9 if !self.ops.events_only && self.rng.chance(40) => self.walk(),
                10 if !self.ops.events_only && self.rng.chance(20) && !self.events.is_empty() => {
                    self.log.push("events lost".into());
                    // A walk does not see a file vanish with a folder that has
                    // no row of its own (ADR-0101).
                    self.raced.clear();
                    self.events.clear();
                }
                _ => {}
            }
            if (self.loose || self.ops.events_only) && self.late.chance(8) {
                self.log.push("free up".into());
                self.free_up();
            }
            // An outdated answer is one that raced the move: gone after the
            // next step of the client.
            if step >= 3 {
                self.fs.stale.lock().unwrap().clear();
            }
            self.check_step()?;
        }
        while self.users > 0 {
            self.users -= 1;
            self.user_op(ops);
        }
        if !started {
            self.start();
        }
        while !self.events.is_empty() {
            self.deliver();
            self.check_step()?;
        }
        self.settle().await
    }

    async fn overtaken(&mut self, before: Before, act: fn(&mut Case), unanswered: bool) -> Result<(), Failure> {
        self.seed_file("/quelle/a", b"moved");
        match before {
            Before::BothThere => {
                self.seed_file("/ziel/a", b"first");
                // With its bytes here, to be edited.
                self.fs.dehydrated.lock().unwrap().remove(&self.fs.identity(&self.abs("/ziel/a")).unwrap());
                self.write("/ziel/a", b"old");
            }
            Before::NewFolder => {
                std::fs::create_dir(self.abs("/ziel")).unwrap();
                self.upload_event("/ziel");
                self.upload().await;
                self.write("/ziel/a", b"old");
            }
            Before::Nothing => self.write("/ziel/a", b"old"),
        }
        self.intended.insert("/ziel/a".into(), b"old".to_vec());
        self.upload_event("/ziel/a");
        self.slow = Some(act);
        self.unanswered = unanswered;
        self.upload().await;
        if self.slow.is_some() {
            return Err("the upload never started".into());
        }
        self.settle().await?;
        match self.log.iter().find(|line| line.starts_with("CONFLICT")) {
            Some(line) => Err(format!("one device only, and {line}")),
            None => Ok(()),
        }
    }

    /// Run the client until nothing changes any more, then judge the result.
    async fn settle(&mut self) -> Result<(), Failure> {
        self.log.push("settle".into());
        let mut before = self.state();
        for round in 0..14 {
            // What a race left to report is reported like everything else.
            for _ in 0..self.events.len() {
                self.deliver();
                self.check_step()?;
            }
            if !self.ops.events_only {
                self.walk();
            }
            self.resolve().await;
            self.check_step()?;
            self.upload().await;
            self.check_step()?;
            self.pull().await;
            self.check_step()?;
            let now = self.state();
            if round > 1 && now == before && self.check_end().is_ok() {
                return Ok(());
            }
            before = now;
        }
        self.check_end()?;
        Err("never quiet".into())
    }
}

fn scenario(seed: u64, db: &Arc<LocalDb>, api: &AuthedApi, server: &Shared, runtime: &tokio::runtime::Runtime, ops: Ops) -> Result<(), Failure> {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut case = Case::new(seed, db.clone(), api.clone(), server.clone(), ops);
        let outcome = runtime.block_on(async {
            case.run(ops).await?;
            if ops.other_client {
                case.another_client().await?;
            }
            Ok::<_, Failure>(())
        });
        outcome.map_err(|why| {
            let calls = server.lock().unwrap().calls.join("\n  ");
            format!("{why}\n  {}\n server:\n  {calls}", case.log.join("\n  "))
        })
    }));
    result.unwrap_or_else(|_| Err("panicked".into()))
}

/// Runs `seeds` on a few threads; the first failures with their scenarios.
fn run_seeds(seeds: std::ops::Range<u64>, ops: Ops) -> (usize, Vec<(u64, Failure)>) {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()) as u64;
    let failures = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for t in 0..threads {
            let (seeds, failures) = (seeds.clone(), &failures);
            scope.spawn(move || {
                let server = Shared::default();
                let (api, _api_db) = crate::api::authed_for(serve(server.clone()), "token");
                let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                let db = Arc::new(LocalDb::open(":memory:").unwrap());
                for seed in seeds.filter(|s| s % threads == t) {
                    if let Err(why) = scenario(seed, &db, &api, &server, &runtime, ops) {
                        failures.lock().unwrap().push((seed, why));
                    }
                }
            });
        }
    });
    let mut failures = failures.into_inner().unwrap();
    // The shortest scenario reads best.
    failures.sort_by_key(|f| f.1.lines().count());
    (failures.len(), failures)
}

#[test]
fn a_folder_another_client_replaces_loses_nothing() {
    let server = Shared::default();
    let (api, _api_db) = crate::api::authed_for(serve(server.clone()), "token");
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let db = Arc::new(LocalDb::open(":memory:").unwrap());
    let seeds = std::env::var("SIM_SEEDS").ok().and_then(|n| n.parse().ok()).unwrap_or(150);
    let mut failures = Vec::new();
    for seed in 0..seeds {
        let mut case = Case::new(seed, db.clone(), api.clone(), server.clone(), Ops::default());
        case.start();
        if let Err(why) = runtime.block_on(case.another_client_replaces_a_folder()) {
            failures.push((seed, format!("{why}\n  {}", case.log.join("\n  "))));
        }
    }
    failures.sort_by_key(|f| f.1.lines().count());
    assert!(failures.is_empty(), "{} failed, seed {}: {}", failures.len(), failures[0].0, failures[0].1);
}

#[cfg(unix)]
#[test]
fn a_folder_renamed_behind_a_link_moves_like_any_other() {
    let server = Shared::default();
    let (api, _api_db) = crate::api::authed_for(serve(server.clone()), "token");
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let db = Arc::new(LocalDb::open(":memory:").unwrap());
    let seeds = std::env::var("SIM_SEEDS").ok().and_then(|n| n.parse().ok()).unwrap_or(150);
    let mut failures = Vec::new();
    for seed in 0..seeds {
        let mut case = Case::new(seed, db.clone(), api.clone(), server.clone(), Ops::default());
        case.start();
        if let Err(why) = runtime.block_on(case.a_folder_renamed_behind_a_link()) {
            failures.push((seed, format!("{why}\n  {}", case.log.join("\n  "))));
        }
    }
    failures.sort_by_key(|f| f.1.lines().count());
    assert!(failures.is_empty(), "{} failed, seed {}: {}", failures.len(), failures[0].0, failures[0].1);
}

/// Delete the folder "/ziel" and give "/quelle" its name, as reported by the
/// watcher while the upload of "/ziel/a" is still on its way.
fn replace_the_folder(case: &mut Case) {
    case.log.push("user: replace folder /ziel by /quelle".into());
    case.intended.remove("/ziel/a");
    std::fs::rename(case.abs("/ziel"), case.deleted.path().join("ziel")).unwrap();
    let content = case.intended.remove("/quelle/a").unwrap();
    case.intended.insert("/ziel/a".into(), content);
    std::fs::rename(case.abs("/quelle"), case.abs("/ziel")).unwrap();
    case.events.push_back(Event::Deleted("/ziel/a".into()));
    case.events.push_back(Event::Deleted("/ziel".into()));
    case.events.push_back(Event::Renamed("/quelle".into(), "/ziel".into()));
}

/// [`replace_the_folder`], the rename reported as Windows may: as two events.
fn replace_the_folder_in_two_events(case: &mut Case) {
    replace_the_folder(case);
    case.events.pop_back();
    case.events.push_back(Event::Deleted("/quelle".into()));
    case.events.push_back(Event::Came("/ziel".into()));
}

fn delete_the_folder(case: &mut Case) {
    case.log.push("user: delete folder /ziel".into());
    case.intended.remove("/ziel/a");
    std::fs::rename(case.abs("/ziel"), case.deleted.path().join("ziel")).unwrap();
    case.events.push_back(Event::Deleted("/ziel/a".into()));
    case.events.push_back(Event::Deleted("/ziel".into()));
}

fn delete_the_file(case: &mut Case) {
    case.log.push("user: delete /ziel/a".into());
    case.discard("/ziel/a");
    case.intended.remove("/ziel/a");
    case.events.push_back(Event::Deleted("/ziel/a".into()));
}

fn rename_the_file(case: &mut Case) {
    case.log.push("user: rename /ziel/a /ziel/b".into());
    case.rename("/ziel/a", "/ziel/b");
    case.events.push_back(Event::Renamed("/ziel/a".into(), "/ziel/b".into()));
}

fn replace_the_file(case: &mut Case) {
    delete_the_file(case);
    case.log.push("user: create /ziel/a again".into());
    case.write("/ziel/a", b"newest");
    case.intended.insert("/ziel/a".into(), b"newest".to_vec());
    case.events.push_back(Event::Upload("/ziel/a".into()));
}

fn edit_the_file(case: &mut Case) {
    case.log.push("user: edit /ziel/a".into());
    case.write("/ziel/a", b"newest");
    case.intended.insert("/ziel/a".into(), b"newest".to_vec());
    case.events.push_back(Event::Upload("/ziel/a".into()));
}

type Act = fn(&mut Case);

/// What the folder "/ziel" and its file are before the upload that is slow.
#[derive(Debug, Clone, Copy)]
enum Before {
    /// Neither is on the server, and the folder is not staged.
    Nothing,
    /// The folder is made there first.
    NewFolder,
    /// Both are on the server, the upload is an edit.
    BothThere,
}

/// The upload of "/ziel/a" takes effect only after the user has gone on: the
/// server ends with what the user has, and nothing is taken for a conflict.
#[test]
fn an_upload_overtaken_by_the_user_leaves_no_trace() {
    let server = Shared::default();
    let (api, _api_db) = crate::api::authed_for(serve(server.clone()), "token");
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let db = Arc::new(LocalDb::open(":memory:").unwrap());
    let acts: [(&str, Act); 7] = [
        ("folder replaced", replace_the_folder),
        ("folder replaced, two events", replace_the_folder_in_two_events),
        ("folder deleted", delete_the_folder),
        ("file deleted", delete_the_file),
        ("file renamed", rename_the_file),
        ("file replaced", replace_the_file),
        ("file edited", edit_the_file),
    ];
    let mut failures = Vec::new();
    for (name, act) in acts {
        for before in [Before::Nothing, Before::NewFolder, Before::BothThere] {
            for unanswered in [false, true] {
                for seed in 0..4 {
                    let mut case = Case::new(seed, db.clone(), api.clone(), server.clone(), Ops::default());
                    case.start();
                    let outcome = runtime.block_on(case.overtaken(before, act, unanswered));
                    if let Err(why) = outcome {
                        let calls = server.lock().unwrap().calls.join("\n  ");
                        failures.push(format!(
                            "{name}, {before:?}, unanswered {unanswered}, seed {seed}: {why}\n  {}\n server:\n  {calls}",
                            case.log.join("\n  "),
                        ));
                        break;
                    }
                }
            }
        }
    }
    let first: Vec<String> = failures.iter().map(|f| f.lines().next().unwrap_or("").to_string()).collect();
    failures.sort_by_key(|f| f.lines().count());
    assert!(failures.is_empty(), "{} failed\n{}\n\n{}", failures.len(), first.join("\n"), failures[0]);
}

/// Seeds that once lost a file, far beyond the range run every time.
const ONCE_LOST: [u64; 4] = [42575, 65948, 154901, 163770];

#[test]
fn scenarios_that_once_lost_a_file() {
    for seed in ONCE_LOST {
        let (_, failures) = run_seeds(seed..seed + 1, Ops::default());
        assert!(failures.is_empty(), "seed {seed}: {}", failures[0].1);
    }
}

#[test]
fn random_scenarios_end_as_the_user_left_them() {
    random_scenarios(Ops::default());
}

/// Held to contents only: see [`Case::loose`].
#[test]
fn random_scenarios_with_folder_renames_keep_every_content() {
    random_scenarios(Ops { folder_rename: true, ..Ops::default() });
}

#[test]
fn random_scenarios_by_events_alone_end_as_the_user_left_them() {
    random_scenarios(Ops { events_only: true, ..Ops::default() });
}

#[test]
fn random_scenarios_by_events_alone_with_folder_renames_keep_every_content() {
    random_scenarios(Ops { folder_rename: true, events_only: true, ..Ops::default() });
}

#[test]
fn random_scenarios_with_requests_in_flight_keep_every_content() {
    random_scenarios(Ops { in_flight: true, ..Ops::default() });
}

#[test]
fn random_scenarios_with_folder_renames_and_requests_in_flight_keep_every_content() {
    random_scenarios(Ops { folder_rename: true, in_flight: true, ..Ops::default() });
}

#[test]
fn random_scenarios_by_events_alone_with_requests_in_flight_keep_every_content() {
    random_scenarios(Ops { events_only: true, in_flight: true, ..Ops::default() });
}

#[test]
fn random_scenarios_by_events_alone_with_folder_renames_and_requests_in_flight_keep_every_content() {
    random_scenarios(Ops { folder_rename: true, events_only: true, in_flight: true, ..Ops::default() });
}

#[test]
fn what_another_client_does_never_takes_an_unnoticed_edit() {
    random_scenarios(Ops { other_client: true, ..Ops::default() });
}

#[test]
fn random_scenarios_replacing_folders_keep_every_content() {
    random_scenarios(Ops { replace_folder: true, ..Ops::default() });
}

#[test]
fn random_scenarios_by_events_alone_replacing_folders_keep_every_content() {
    random_scenarios(Ops { replace_folder: true, events_only: true, ..Ops::default() });
}

#[test]
fn random_scenarios_replacing_folders_with_requests_in_flight_keep_every_content() {
    random_scenarios(Ops { replace_folder: true, in_flight: true, ..Ops::default() });
}

fn random_scenarios(ops: Ops) {
    let seeds = match (std::env::var("SIM_SEED"), std::env::var("SIM_SEEDS")) {
        (Ok(one), _) => {
            let one: u64 = one.parse().unwrap();
            one..one + 1
        }
        (_, Ok(n)) => 0..n.parse().unwrap(),
        _ => 0..2000,
    };
    let (count, failures) = run_seeds(seeds, ops);
    let show: Vec<String> = failures.iter().take(std::env::var("SIM_SHOW").ok().and_then(|n| n.parse().ok()).unwrap_or(3)).map(|(seed, why)| format!("seed {seed}: {why}")).collect();
    let kinds: Vec<&str> = failures.iter().take(40).map(|(_, why)| why.lines().next().unwrap_or("")).collect();
    assert!(count == 0, "{count} scenario(s) failed\n{}\n\n{}", kinds.join("\n"), show.join("\n\n"));
}
