//! Virtual file placeholder support.
//!
//! On Windows we use the Cloud Files API so files appear in Explorer
//! immediately as placeholders (with the cloud icon) and are downloaded on
//! demand when the user opens them.
//!
//! On macOS and Linux we fall back to eager download: every file is fully
//! written to disk during the sync cycle.  (macOS File Provider requires a
//! sandboxed App Extension; Linux FUSE would need a separate mount point —
//! both are tracked as future work.)

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::api::AuthedApi;
use crate::db::LocalDb;

// ─── Shared types ─────────────────────────────────────────────────────────────

/// Outcome of a `convert_to_placeholder` call. Captures *how* the conversion
/// resolved so callers (e.g. `ensure_placeholders`) can aggregate stats and
/// reason about why some files fail.
#[must_use]
pub enum ConvertOutcome {
    /// Conversion succeeded.
    Succeeded,
    /// File was already a CF placeholder — treated as success (idempotent).
    AlreadyPlaceholder,
    /// Refused with `0x8007017C` / `0x80070186` on an entry that is not a
    /// placeholder yet. Usually means the CF filter driver still does not see
    /// the file under a registered sync root.
    NotUnderSyncRoot,
    /// Any other error (bad path, access denied, …).
    Failed(anyhow::Error),
}

/// What [`ensure_placeholder`] did with the entry, so the caller knows
/// whether the server's bytes are now represented on disk or still have to be
/// written the hard way.
#[derive(Debug, PartialEq, Eq)]
pub enum PlaceholderOutcome {
    /// A fresh placeholder was created — nothing was there before.
    Created,
    /// An existing entry was re-pointed at the server's current state: new
    /// size and identity, local bytes dropped, so the next read fetches them.
    Updated,
    /// The entry exists but cannot be turned back into a dehydrated
    /// placeholder — the usual reason is a pinned file, which the user asked
    /// to keep on this device. The caller has to write the bytes itself.
    NeedsFullDownload,
}

/// Metadata needed to create a single placeholder entry.
pub struct PlaceholderInfo<'a> {
    /// Path relative to the sync-root, forward-slash separated, leading slash
    /// included (e.g. `/docs/report.pdf`).
    pub relative_path: &'a str,
    /// File size in bytes as reported by the server.
    pub size:  i64,
    /// Last-modified time as a Unix timestamp (seconds since epoch).
    pub mtime: i64,
}

/// Context the hydration callback uses to download a file when Windows asks
/// for its content.
pub struct HydrationCtx {
    pub api:            AuthedApi,
    pub db:             Arc<LocalDb>,
    pub rt:             tokio::runtime::Handle,
    pub server_root_id: String,
    /// Routes the hydration download to /shared-mounts vs /sync-roots (ADR-0011).
    pub is_mount:       bool,
}

// ─── Active connections ───────────────────────────────────────────────────────
//
// Windows refuses to unregister a sync root that is still connected
// (`0x8007017C`) and keeps listing the folder as a cloud root. The engine loop
// owns the connections' lifetime, but a root can be removed at any moment from
// a command, so both meet in this registry. It is generic so that the rules are
// testable without the Cloud Files API.

/// Comparison key for a local path: case- and separator-insensitive, without
/// the verbatim prefix or trailing separators. The Windows rule, applied on
/// every platform so it is testable where CI runs.
fn normalize_path(path: &str) -> String {
    let mut normalized = path.replace('/', "\\").to_lowercase();
    if let Some(without_prefix) = normalized.strip_prefix("\\\\?\\") {
        normalized = without_prefix.to_string();
    }
    while normalized.len() > 3 && normalized.ends_with('\\') {
        normalized.pop();
    }
    normalized
}

struct Registry<C> {
    /// Path key to (id of the registration, connection). No `C` is ever
    /// dropped while this is locked: disconnecting blocks.
    entries: Option<HashMap<String, (u64, C)>>,
    next_id: u64,
}

struct ConnectionRegistry<C>(Mutex<Registry<C>>);

impl<C> ConnectionRegistry<C> {
    const fn new() -> Self {
        Self(Mutex::new(Registry { entries: None, next_id: 0 }))
    }

    fn lock(&self) -> MutexGuard<'_, Registry<C>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn take(&self, path: &Path) -> Option<C> {
        let key = normalize_path(&path.to_string_lossy());
        let entry = self.lock().entries.as_mut()?.remove(&key);
        entry.map(|(_, connection)| connection)
    }

    /// Disconnects `path`, if connected, and only then runs `then`.
    fn disconnect_then<T>(&self, path: &Path, then: impl FnOnce() -> T) -> T {
        drop(self.take(path));
        then()
    }
}

/// Owns the connections added through it; dropping it disconnects those which
/// are still its own — not the ones already taken by [`unregister`], and not a
/// newer lease's connection for the same path.
pub struct Lease<'a, C> {
    registry: &'a ConnectionRegistry<C>,
    held:     Vec<(String, u64)>,
}

impl<'a, C> Lease<'a, C> {
    fn new(registry: &'a ConnectionRegistry<C>) -> Self {
        Self { registry, held: Vec::new() }
    }

    pub fn hold(&mut self, path: &Path, connection: C) {
        let key = normalize_path(&path.to_string_lossy());
        let replaced = {
            let mut registry = self.registry.lock();
            registry.next_id += 1;
            let id = registry.next_id;
            self.held.push((key.clone(), id));
            registry.entries.get_or_insert_default().insert(key, (id, connection))
        };
        drop(replaced);
    }
}

impl<C> Drop for Lease<'_, C> {
    fn drop(&mut self) {
        let mut own = Vec::with_capacity(self.held.len());
        if let Some(entries) = self.registry.lock().entries.as_mut() {
            for (key, id) in self.held.drain(..) {
                if entries.get(&key).is_some_and(|(current, _)| *current == id) {
                    own.extend(entries.remove(&key));
                }
            }
        }
        drop(own);
    }
}

static CONNECTIONS: ConnectionRegistry<Connection> = ConnectionRegistry::new();

/// A lease on the process-wide connection registry.
pub fn connection_lease() -> Lease<'static, Connection> {
    Lease::new(&CONNECTIONS)
}

// ─── Platform dispatch ────────────────────────────────────────────────────────

#[cfg(target_os = "windows")]
mod windows;
#[cfg(not(target_os = "windows"))]
mod stub;

// Re-export the platform-specific `Connection` type and all public functions.
// `register`/`unregister` are wrapped below instead of re-exported directly —
// see the comment on `register`.
#[cfg(target_os = "windows")]
pub use windows::{Connection, connect, Exclusive,
                  convert_to_placeholder, ensure_placeholder, hydrate_file,
                  dehydrate_file, mark_in_sync, mark_syncing, is_dehydrated, is_in_sync, lost_in_sync, change_time,
                  mark_excluded, set_pinned, set_unpinned,
               placeholder_identity, set_placeholder_identity};
#[cfg(target_os = "windows")]
use windows::{register as platform_register, unregister as platform_unregister};
#[cfg(target_os = "windows")]
use windows::{
    reconcile_explorer_namespace as platform_reconcile_explorer_namespace,
    sync_explorer_namespace as platform_sync_explorer_namespace,
};

#[cfg(not(target_os = "windows"))]
pub use stub::{Connection, connect,
               convert_to_placeholder, ensure_placeholder, hydrate_file,
               dehydrate_file, mark_in_sync, mark_syncing, is_dehydrated, is_in_sync, lost_in_sync,
               mark_excluded, set_pinned, set_unpinned,
               placeholder_identity, set_placeholder_identity};
#[cfg(not(target_os = "windows"))]
use stub::{register as platform_register, unregister as platform_unregister};

/// Registers `local_path` as a Cloud Files sync root (Windows: WinRT
/// `StorageProviderSyncRootManager`; no-op elsewhere).
///
/// Runs on a blocking thread, never directly on a Tokio executor thread: the
/// underlying WinRT/COM call can initialize the calling OS thread's COM
/// apartment as a side effect, and callers here (`engine_loop`'s periodic
/// re-registration, `placeholder_pass`) run on Tokio's small, reused pool
/// of async worker threads. A native Win32 dialog invoked later and
/// dispatched onto one of those same pooled threads then silently fails its
/// COM-dependent content enumeration (apartment mismatch) while still
/// drawing an empty window — this was diagnosed as the cause of a
/// permanently blank folder-picker dialog.
pub async fn register(local_path: &std::path::Path, display_name: &str) -> anyhow::Result<()> {
    let local_path = local_path.to_path_buf();
    let display_name = display_name.to_string();
    tokio::task::spawn_blocking(move || platform_register(&local_path, &display_name))
        .await
        .map_err(|e| anyhow::anyhow!("spawn_blocking: {e}"))?
}

/// Unregisters a Cloud Files sync root, disconnecting it first if the engine
/// loop still holds its connection. See [`register`] for why this runs on a
/// blocking thread; disconnecting additionally waits for running hydration
/// callbacks, which themselves need the Tokio runtime.
pub async fn unregister(local_path: &std::path::Path) -> anyhow::Result<()> {
    let local_path = local_path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        CONNECTIONS.disconnect_then(&local_path, || platform_unregister(&local_path))
    })
        .await
        .map_err(|e| anyhow::anyhow!("spawn_blocking: {e}"))?
}

/// Reconcile stale PrivaSync roots and refresh the Explorer namespace.
#[cfg(target_os = "windows")]
pub async fn reconcile_explorer_namespace(roots: Vec<(String, String)>) -> anyhow::Result<()> {
    tokio::task::spawn_blocking(move || platform_reconcile_explorer_namespace(&roots))
        .await
        .map_err(|e| anyhow::anyhow!("spawn_blocking: {e}"))?
}

/// Refresh the Explorer namespace from the current roots.
#[cfg(target_os = "windows")]
pub async fn sync_explorer_namespace(roots: Vec<(String, String)>) -> anyhow::Result<()> {
    tokio::task::spawn_blocking(move || platform_sync_explorer_namespace(&roots))
        .await
        .map_err(|e| anyhow::anyhow!("spawn_blocking: {e}"))?
}

#[cfg(not(target_os = "windows"))]
pub async fn reconcile_explorer_namespace(_roots: Vec<(String, String)>) -> anyhow::Result<()> {
    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub async fn sync_explorer_namespace(_roots: Vec<(String, String)>) -> anyhow::Result<()> {
    Ok(())
}

/// Returns `true` on platforms that support on-demand placeholder files.
/// On other platforms all files are downloaded eagerly.
pub fn supports_placeholders() -> bool {
    cfg!(target_os = "windows")
}

/// A path that is the root of its own volume — `D:\`, `C:\`, `/`, or a bare
/// UNC share — as opposed to a directory inside one.
///
/// Spelled out rather than delegated to `Path::parent().is_none()`. That
/// delegation was correct on Windows and meaningless anywhere else: to a Unix
/// path parser `D:\` is one ordinary filename, so `parent()` answers `Some("")`
/// and the rule silently inverted. CI runs on Linux, which is where it
/// surfaced — the Windows rule has to be expressible (and testable) on the
/// platform that checks it.
pub fn is_volume_root(local_path: &std::path::Path) -> bool {
    let raw = local_path.to_string_lossy();
    let path = raw.trim();
    if path.is_empty() {
        return false;
    }
    if path == "/" {
        return true;
    }

    // Windows drive root: `D:`, `D:\`, `D:/`.
    let b = path.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        return match b.len() {
            2 => true,
            3 => b[2] == b'\\' || b[2] == b'/',
            _ => false,
        };
    }

    // Bare UNC share: `\\server\share`, with nothing below it.
    if let Some(rest) = path.strip_prefix(r"\\") {
        let parts: Vec<&str> = rest.trim_end_matches('\\').split('\\').collect();
        return parts.len() == 2 && parts.iter().all(|p| !p.is_empty());
    }

    false
}

/// Whether *this* sync root can carry Cloud Files placeholders.
///
/// Platform support is only half the question. The Cloud Filter API refuses a
/// volume root outright: `StorageProviderSyncRootManager::Register` answers
/// `0x8007017C` (`ERROR_CLOUD_FILE_INVALID_REQUEST`) for `D:\`, the filter
/// never attaches, and `CfConnectSyncRoot` then fails too. A root registered
/// that way is the worst of both worlds — Explorer sees a cloud provider for
/// the entire drive that never answers, and every placeholder conversion
/// fails one by one (a field log showed 23925 failures out of 26358 files).
///
/// Such a root is still perfectly syncable, just without the on-demand
/// hydration and the Explorer status column: files are transferred in full,
/// like on a platform with no placeholder support at all. Every CF-touching
/// path asks this instead of [`supports_placeholders`] so that fallback is
/// the same one non-Windows already takes (ADR-0057).
pub fn placeholders_available_for(local_path: &std::path::Path) -> bool {
    supports_placeholders() && !is_volume_root(local_path)
}

/// Make a path either fully resident on this device (pin + hydrate) or
/// reclaimable (unpin + dehydrate). Backs the "always keep on device" /
/// "free up space" context-menu verbs (ADR-0021). On non-Windows this is a
/// no-op — every file is already fully on disk.
pub fn set_resident(path: &std::path::Path, resident: bool) -> anyhow::Result<()> {
    if resident {
        set_pinned(path)?;
        hydrate_file(path)
    } else {
        set_unpinned(path)?;
        dehydrate_file(path)
    }
}

// ─── Hydration decisions ──────────────────────────────────────────────────────
//
// Explorer asks for a placeholder's bytes one window at a time, so a single
// file is hydrated by many independent HTTP requests. The two decisions below
// are what keeps that safe and cheap; they live here rather than in the
// Windows callback because they are ordinary logic, testable on any platform.

/// Whether a hydration response may be served, given the server version the
/// local placeholder row was created for and the version the response came
/// from.
///
/// Each window is its own request, so a file rewritten on the server midway
/// through hydration would otherwise be stitched together from two different
/// versions — a torn file that the sync engine would then consider `synced`.
/// A missing version on either side means there is nothing to pin against
/// (Shared Mounts do not carry one, and neither do older servers); the
/// hydration proceeds rather than failing on a check that cannot be made.
pub(crate) fn hydration_version_matches(placeholder: Option<i64>, response: Option<i64>) -> bool {
    match (placeholder, response) {
        (Some(a), Some(b)) => a == b,
        _ => true,
    }
}

/// The version to pin a hydration against, out of a local row's stored
/// `server_version`. That column carries `-1` until a version is actually
/// known, which means "nothing to pin against" rather than version minus one.
pub(crate) fn pinnable_version(stored: i64) -> Option<i64> {
    (stored >= 0).then_some(stored)
}

/// `CfExecute` takes offsets and lengths in multiples of this, except at the
/// end of the file.
const TRANSFER_ALIGN: usize = 4096;
/// Size at which arrived bytes are handed to Windows.
const TRANSFER_BLOCK: usize = 1 << 20;
/// Hand over sooner than that after this long: Windows gives up on a request
/// after 60 s without a transfer.
const TRANSFER_FLUSH: std::time::Duration = std::time::Duration::from_secs(5);

/// Hand the bytes `*done..end` of a file to `transfer` while they arrive.
/// `*done` moves past every block handed over, so after an error the rest of
/// the request starts there. `false` from `transfer` ends the download.
///
/// A server that ignored the `Range` answers 200 with the whole file, and the
/// window is cut out here.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) async fn stream_window(
    stream:   &mut crate::api::DownloadStream,
    done:     &mut i64,
    end:      i64,
    mut transfer: impl FnMut(i64, &[u8]) -> bool,
) -> anyhow::Result<()> {
    let mut hand_over = |done: &mut i64, buf: &mut Vec<u8>, len: usize| {
        if len > 0 {
            anyhow::ensure!(transfer(*done, &buf[..len]), "Windows refused the data at offset {done}");
            *done += len as i64;
            buf.drain(..len);
        }
        Ok(())
    };
    let mut skip = if stream.is_partial { 0 } else { (*done).max(0) as usize };
    let mut buf = Vec::new();
    let mut handed = std::time::Instant::now();
    while *done + (buf.len() as i64) < end {
        let Some(piece) = stream.next_piece().await? else { break };
        let from = skip.min(piece.len());
        skip -= from;
        let wanted = (end - *done) as usize - buf.len();
        buf.extend_from_slice(&piece[from..piece.len().min(from.saturating_add(wanted))]);
        let complete = *done + buf.len() as i64 == end;
        if !complete && (buf.len() >= TRANSFER_BLOCK || handed.elapsed() >= TRANSFER_FLUSH) {
            let aligned = buf.len() - buf.len() % TRANSFER_ALIGN;
            hand_over(done, &mut buf, aligned)?;
            handed = std::time::Instant::now();
        }
    }
    let complete = *done + buf.len() as i64 == end;
    let rest = if complete { buf.len() } else { buf.len() - buf.len() % TRANSFER_ALIGN };
    hand_over(done, &mut buf, rest)?;
    anyhow::ensure!(*done == end, "the data ends at offset {done} instead of {end}");
    Ok(())
}

#[cfg(test)]
mod hydration_tests {
    use super::*;

    #[test]
    fn a_response_from_the_placeholders_own_version_is_served() {
        assert!(hydration_version_matches(Some(7), Some(7)));
    }

    #[test]
    fn a_response_from_a_different_version_is_refused() {
        assert!(
            !hydration_version_matches(Some(7), Some(8)),
            "serving this window would stitch the file together from two server versions"
        );
    }

    #[test]
    fn an_unpinnable_hydration_is_served_rather_than_refused() {
        assert!(hydration_version_matches(None, Some(8)), "placeholder predates version tracking");
        assert!(hydration_version_matches(Some(7), None), "endpoint sends no version (Shared Mount)");
    }

    #[test]
    fn an_unknown_stored_version_is_nothing_to_pin_against() {
        assert_eq!(pinnable_version(-1), None, "-1 is the not-yet-known sentinel, not a version");
        assert_eq!(pinnable_version(0), Some(0));
        assert_eq!(pinnable_version(7), Some(7));
    }

    /// Stream `start..end` out of a server answering `body`, and return the
    /// blocks handed over, where it stopped and how it ended.
    async fn hydrate(
        status: usize, body: &[u8], start: i64, end: i64,
    ) -> (Vec<(i64, Vec<u8>)>, i64, anyhow::Result<()>) {
        let mut server = mockito::Server::new_async().await;
        let _m = server.mock("GET", mockito::Matcher::Any)
            .with_status(status).with_body(body).create_async().await;
        let mut client = crate::api::ApiClient::new(server.url(), Default::default());
        client.set_token("t");
        let mut stream = client.download_stream("r1", "/a", false, None).await.unwrap();
        let (mut blocks, mut done) = (Vec::new(), start);
        let result = stream_window(&mut stream, &mut done, end, |offset, data| {
            blocks.push((offset, data.to_vec()));
            true
        }).await;
        (blocks, done, result)
    }

    fn bytes(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i / 7) as u8).collect()
    }

    #[tokio::test]
    async fn a_window_arrives_in_aligned_blocks() {
        let body = bytes(3 * TRANSFER_BLOCK + 123);
        let end = 4096 + body.len() as i64;
        let (blocks, done, result) = hydrate(206, &body, 4096, end).await;
        result.unwrap();
        assert_eq!(done, end);
        assert!(blocks.len() > 1, "held back as a whole");
        let mut next = 4096;
        for (i, (offset, data)) in blocks.iter().enumerate() {
            assert_eq!(*offset, next);
            assert_eq!(offset % 4096, 0);
            assert!(i == blocks.len() - 1 || data.len() % 4096 == 0);
            next += data.len() as i64;
        }
        assert_eq!(blocks.into_iter().flat_map(|b| b.1).collect::<Vec<_>>(), body);
    }

    #[tokio::test]
    async fn an_ignored_range_is_cut_down_to_the_window_locally() {
        let body = bytes(3 * 4096 + 5);
        let (blocks, _, result) = hydrate(200, &body, 4096, 8192).await;
        result.unwrap();
        assert_eq!(blocks, [(4096, body[4096..8192].to_vec())]);
    }

    #[tokio::test]
    async fn data_ending_early_is_an_error_after_the_aligned_part() {
        let body = bytes(4096 + 100);
        let (blocks, done, result) = hydrate(206, &body, 0, 3 * 4096).await;
        assert!(result.is_err());
        assert_eq!((done, blocks.len()), (4096, 1), "an unaligned tail must not be handed over");
    }

    #[tokio::test]
    async fn an_empty_answer_is_an_error() {
        let (blocks, done, result) = hydrate(206, b"", 0, 4096).await;
        assert!(result.is_err());
        assert_eq!((done, blocks.len()), (0, 0));
    }

    /// The Cloud Filter API refuses a volume root — registering one anyway is
    /// what left Explorer with a provider for the whole drive that never
    /// answers, and every placeholder conversion failing (ADR-0057).
    #[test]
    fn a_volume_root_carries_no_placeholders() {
        use std::path::Path;
        // Every case runs on every platform — the rule is about the *shape* of
        // the path, not about how the host's parser happens to read it.
        for root in [r"D:\", r"C:\", "D:/", "d:", "/", r"\\server\share", r"\\server\share\"] {
            assert!(is_volume_root(Path::new(root)), "{root} is a volume root");
        }
        for inside in [
            r"D:\PrivaSync", r"D:\Backup\Fotos", "C:/Users/user/Sync",
            r"\\server\share\unterordner", "/home/user/sync", "", "   ",
        ] {
            assert!(!is_volume_root(Path::new(inside)), "{inside} is not a volume root");
        }

        assert!(!placeholders_available_for(Path::new(r"D:\")),
            "a drive root falls back to full downloads, like a platform without CF");
        assert_eq!(
            placeholders_available_for(Path::new(r"D:\PrivaSync")),
            supports_placeholders(),
            "a directory inside the volume is limited only by the platform",
        );
    }
}

#[cfg(test)]
mod registry_tests {
    use super::*;

    type Log = Arc<Mutex<Vec<&'static str>>>;

    struct Fake(&'static str, Log);
    impl Drop for Fake {
        fn drop(&mut self) {
            self.1.lock().unwrap().push(self.0);
        }
    }

    fn dropped(log: &Log) -> Vec<&'static str> {
        log.lock().unwrap().clone()
    }

    #[test]
    fn unregistering_disconnects_that_root_first_and_only_that_one() {
        let (registry, log) = (ConnectionRegistry::new(), Log::default());
        let mut lease = Lease::new(&registry);
        lease.hold(Path::new(r"C:\Sync\a"), Fake("a", log.clone()));
        lease.hold(Path::new(r"C:\Sync\b"), Fake("b", log.clone()));

        registry.disconnect_then(Path::new(r"C:\Sync\a"), || {
            log.lock().unwrap().push("unregister");
        });
        assert_eq!(dropped(&log), ["a", "unregister"]);

        drop(lease);
        assert_eq!(dropped(&log), ["a", "unregister", "b"], "the lease drops the rest, once");
    }

    #[test]
    fn unregistering_an_unconnected_path_still_runs() {
        let registry = ConnectionRegistry::<Fake>::new();
        assert_eq!(registry.disconnect_then(Path::new(r"C:\never"), || 7), 7);
    }

    #[test]
    fn an_old_lease_does_not_drop_a_newer_connection_for_the_same_path() {
        let (registry, log) = (ConnectionRegistry::new(), Log::default());
        let path = Path::new(r"C:\Sync\a");
        let mut old = Lease::new(&registry);
        old.hold(path, Fake("old", log.clone()));
        let mut new = Lease::new(&registry);
        new.hold(path, Fake("new", log.clone()));
        assert_eq!(dropped(&log), ["old"], "a replaced connection is disconnected");

        drop(old);
        assert_eq!(dropped(&log), ["old"]);
        drop(new);
        assert_eq!(dropped(&log), ["old", "new"]);
    }

    #[test]
    fn a_connection_is_found_under_any_spelling_of_its_path() {
        let (registry, log) = (ConnectionRegistry::new(), Log::default());
        let mut lease = Lease::new(&registry);
        lease.hold(Path::new(r"C:\Users\Alice\Sync"), Fake("a", log.clone()));

        assert!(registry.take(Path::new(r"C:\Users\Alice\Sync2")).is_none());
        assert!(registry.take(Path::new(r"\\?\c:/users/ALICE/sync\")).is_some());
    }
}
