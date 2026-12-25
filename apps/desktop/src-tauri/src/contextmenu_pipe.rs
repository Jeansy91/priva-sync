//! Daemon side of the Explorer context menu (ADR-0021).
//!
//! [`DaemonBackend`] turns a filesystem path into the menu tree and performs
//! the side effect of each verb, reusing the existing sync/CF building blocks.
//! On Windows [`spawn_pipe_server`] hosts it behind the named pipe the shell
//! extension talks to; the pure protocol + verb logic lives in [`contextmenu`].

use std::path::Path;
use std::sync::Arc;

use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::Notify;
use tracing::{info, warn};

use crate::contextmenu::{self, Located, MenuBackend, MenuNode, MenuVerb, PathMenuState, RootRef};
use crate::db::LocalDb;

// Pipe-name derivation shared verbatim with the shell extension crate.
#[allow(dead_code)]
#[path = "../../shell/src/pipe_name.rs"]
mod pipe_name;

/// Snapshot the local DB's sync roots in the locator's shape — the one
/// DB↔[`RootRef`] bridge, shared by the pipe backend and the deep-link
/// handler.
pub fn db_root_refs(db: &LocalDb) -> Vec<RootRef> {
    db.list_sync_roots()
        .unwrap_or_default()
        .into_iter()
        .map(|r| {
            let is_mount = r.is_mount();
            RootRef {
                local_path:     r.local_path,
                read_only:      r.read_only,
                is_mount,
                server_root_id: r.server_root_id,
                name:           r.name,
                id:             r.id,
            }
        })
        .collect()
}

/// [`contextmenu::locate`] with the relative path spelled like the row's key:
/// NFC, unless a row carries the exact on-disk spelling (ADR-0099).
fn locate_row(db: &LocalDb, roots: &[RootRef], path: &Path) -> Option<Located> {
    use unicode_normalization::UnicodeNormalization as _;
    let mut loc = contextmenu::locate(roots, path)?;
    let normalised: String = loc.relative_path.nfc().collect();
    if normalised != loc.relative_path
        && !matches!(db.get_file(&roots[loc.root_index].id, &loc.relative_path), Ok(Some(_)))
    {
        loc.relative_path = normalised;
    }
    Some(loc)
}

/// Verbs that act on the file itself only apply inside a registered sync root.
fn require_in_sync_root(roots: &[RootRef], path: &Path) -> Result<(), String> {
    contextmenu::locate(roots, path)
        .map(|_| ())
        .ok_or_else(|| "path is not in a sync root".to_string())
}

/// Daemon-side implementation of the menu contract.
pub struct DaemonBackend {
    db:       Arc<LocalDb>,
    app:      AppHandle,
    sync_now: Arc<Notify>,
}

impl DaemonBackend {
    pub fn new(db: Arc<LocalDb>, app: AppHandle, sync_now: Arc<Notify>) -> Self {
        Self { db, app, sync_now }
    }

    /// Snapshot the sync roots in the locator's shape.
    fn root_refs(&self) -> Vec<RootRef> {
        db_root_refs(&self.db)
    }

    /// Classify a path into the state the menu is gated on.
    fn gather_state(&self, path: &Path) -> PathMenuState {
        let roots = self.root_refs();
        let Some(loc) = locate_row(&self.db, &roots, path) else {
            // The context menu is only available inside a registered sync root.
            return PathMenuState::default();
        };
        let root = &roots[loc.root_index];
        let is_dir = path.is_dir();

        // Excluded: matched by the global exclusion patterns (root itself can't be).
        let excluded = !loc.relative_path.is_empty() && {
            let pats = self.db.get_ignore_patterns().unwrap_or_default();
            crate::sync::ignore::IgnoreMatcher::from_patterns(&pats)
                .is_ignored_db_path(&loc.relative_path, is_dir)
        };

        // Conflict: a conflict-copy row exists for this path (ADR-0003/0016).
        let in_conflict = !loc.relative_path.is_empty()
            && self
                .db
                .conflict_copy_path(&root.id, &loc.relative_path)
                .ok()
                .flatten()
                .is_some();

        PathMenuState {
            in_sync_root: true,
            is_mount:     root.is_mount,
            read_only:    root.read_only,
            excluded,
            in_conflict,
            // "pinned" here means "fully resident": a non-dehydrated entry can
            // be freed up, a dehydrated one can be kept on device.
            pinned:       !crate::cloud_files::is_dehydrated(path),
        }
    }

    /// Open an http(s) URL in the user's default browser without blocking
    /// (the shell plugin's `open` blocks while the webview is hidden). Other
    /// schemes are rejected. On Windows this uses `ShellExecuteW` directly, so
    /// there is no cmd.exe (no console flash, no `%`/`&`/`^` interpretation);
    /// macOS uses `open`, Linux `xdg-open`.
    fn open_url(&self, url: &str) -> Result<(), String> {
        let url = browser_url(url)?;

        #[cfg(target_os = "windows")]
        {
            use windows::core::{w, HSTRING};
            use windows::Win32::UI::Shell::ShellExecuteW;
            use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

            let url = HSTRING::from(url);
            // SAFETY: all string arguments are valid null-terminated UTF-16
            // that outlive the call.
            let h = unsafe { ShellExecuteW(None, w!("open"), &url, None, None, SW_SHOWNORMAL) };
            let code = h.0 as isize;
            if code <= 32 {
                return Err(format!("open url: ShellExecuteW failed ({code})"));
            }
            Ok(())
        }
        #[cfg(not(target_os = "windows"))]
        {
            #[cfg(target_os = "macos")]
            let cmd = "open";
            #[cfg(not(target_os = "macos"))]
            let cmd = "xdg-open";
            std::process::Command::new(cmd)
                .arg(url)
                .spawn()
                .map(|_| ())
                .map_err(|e| format!("open url: {e}"))
        }
    }

    fn server_url(&self) -> Result<String, String> {
        let raw = self
            .db
            .config_get("server_url")
            .map_err(|e| e.to_string())?
            .unwrap_or_default();
        if raw.is_empty() {
            return Err("no server configured".into());
        }
        Ok(raw.trim_end_matches('/').to_string())
    }

    /// Build the web-UI deep link for opening an entry in the browser.
    fn web_url(&self, roots: &[RootRef], loc: &Option<Located>, is_dir: bool) -> Result<String, String> {
        let base = self.server_url()?;
        let Some(loc) = loc else { return Ok(format!("{}/files", base.trim_end_matches('/'))) };
        let root = &roots[loc.root_index];
        // Own roots are addressed by name, mounts by share id (= server_root_id).
        let label = if root.is_mount { &root.server_root_id } else { &root.name };
        Ok(contextmenu::web_files_url(&base, label, root.is_mount, &loc.relative_path, is_dir))
    }

    /// Build the web-UI deep link that opens the share dialog for an entry.
    /// Sharing lives in the web app; mounts cannot be re-shared (ADR-0012).
    fn share_url(&self, roots: &[RootRef], loc: &Option<Located>, is_dir: bool) -> Result<String, String> {
        let loc = loc.as_ref().ok_or("path is not in a sync root")?;
        let root = &roots[loc.root_index];
        if root.is_mount {
            return Err("shared mounts cannot be re-shared".into());
        }
        let base = self.server_url()?;
        Ok(contextmenu::web_share_url(&base, &root.name, &loc.relative_path, is_dir))
    }

    /// Append a path-anchored exclusion pattern to the global exclusion list.
    fn add_exclusion(&self, loc: &Option<Located>, is_dir: bool) -> Result<(), String> {
        let loc = loc.as_ref().ok_or("path is not in a sync root")?;
        if loc.relative_path.is_empty() {
            return Err("cannot exclude the sync root itself".into());
        }
        let pattern = if is_dir { format!("{}/", loc.relative_path) } else { loc.relative_path.clone() };
        let mut pats = self.db.get_ignore_patterns().map_err(|e| e.to_string())?;
        if pats.lines().any(|l| l.trim() == pattern) {
            return Ok(()); // already excluded — idempotent
        }
        if !pats.is_empty() && !pats.ends_with('\n') {
            pats.push('\n');
        }
        pats.push_str(&pattern);
        pats.push('\n');
        self.db.set_ignore_patterns(&pats).map_err(|e| e.to_string())?;
        self.sync_now.notify_one();
        Ok(())
    }

    /// Remove the path's exclusion pattern, re-including it in sync.
    fn remove_exclusion(&self, loc: &Option<Located>, is_dir: bool) -> Result<(), String> {
        let loc = loc.as_ref().ok_or("path is not in a sync root")?;
        let with_slash = format!("{}/", loc.relative_path);
        let pats = self.db.get_ignore_patterns().map_err(|e| e.to_string())?;
        let kept: Vec<&str> = pats
            .lines()
            .filter(|l| {
                let t = l.trim();
                t != loc.relative_path && t != with_slash
            })
            .collect();
        let _ = is_dir; // both forms are filtered regardless of current kind
        let next = kept.join("\n");
        self.db.set_ignore_patterns(&next).map_err(|e| e.to_string())?;
        self.sync_now.notify_one();
        Ok(())
    }

    /// Show the desktop window and route it to a known view.
    fn navigate(&self, view: &str) -> Result<(), String> {
        if let Some(win) = self.app.get_webview_window("main") {
            let _ = win.show();
            let _ = win.set_focus();
            let _ = win.unminimize();
        }
        self.app.emit("tray_navigate", view).map_err(|e| e.to_string())
    }

    /// Ask the desktop UI to start the add-sync-root flow for this folder.
    fn start_add_root(&self, path: &Path) -> Result<(), String> {
        if let Some(win) = self.app.get_webview_window("main") {
            let _ = win.show();
            let _ = win.set_focus();
            let _ = win.unminimize();
        }
        self.app
            .emit("contextmenu_add_root", path.to_string_lossy().to_string())
            .map_err(|e| e.to_string())
    }
}

impl DaemonBackend {
    /// The user's UI language (primary tag): the explicit choice, else the
    /// language the UI resolved from the OS locale, else English. Shares the
    /// tray's resolution so the menu never stays English for users who never
    /// opened the language picker.
    fn locale(&self) -> String {
        crate::tray::language(&self.db)
    }
}

impl MenuBackend for DaemonBackend {
    fn menu_for(&self, path: &Path) -> Vec<MenuNode> {
        let items = contextmenu::items(&self.gather_state(path));
        let lc = self.locale();
        contextmenu::decorate(&items, &|key| rust_i18n::t!(key, locale = lc.as_str()).to_string())
    }

    fn invoke(&self, verb: MenuVerb, path: &Path) -> Result<(), String> {
        let roots = self.root_refs();
        let loc = locate_row(&self.db, &roots, path);
        let is_dir = path.is_dir();
        match verb {
            MenuVerb::OpenWeb => {
                let url = self.web_url(&roots, &loc, is_dir)?;
                self.open_url(&url)
            }
            MenuVerb::Share => {
                let url = self.share_url(&roots, &loc, is_dir)?;
                self.open_url(&url)
            }
            MenuVerb::ExcludeFromSync => self.add_exclusion(&loc, is_dir),
            MenuVerb::IncludeInSync   => self.remove_exclusion(&loc, is_dir),
            MenuVerb::KeepOnDevice => {
                require_in_sync_root(&roots, path)?;
                crate::cloud_files::set_resident(path, true).map_err(|e| e.to_string())
            }
            MenuVerb::FreeUpSpace => {
                require_in_sync_root(&roots, path)?;
                // Only what the server has; the rest stays, and is reported.
                let kept = crate::sync::free_up(&self.db, path);
                let lc = self.locale();
                let mut why = Vec::new();
                if kept.unsynced > 0 {
                    why.push(rust_i18n::t!("contextmenu.notFreed", locale = lc.as_str(), count = kept.unsynced).to_string());
                }
                if kept.failed > 0 {
                    why.push(rust_i18n::t!("contextmenu.freeRefused", locale = lc.as_str(), count = kept.failed).to_string());
                }
                if why.is_empty() {
                    return Ok(());
                }
                Err(why.join(" "))
            }
            MenuVerb::ResolveConflict => self.navigate("conflicts"),
            MenuVerb::Synchronize     => self.start_add_root(path),
        }
    }
}

// ─── Named-pipe transport (Windows only) ───────────────────────────────────────

/// Start the named-pipe server that serves the shell extension. No-op on
/// platforms without the Explorer shell extension (ADR-0021: transport per
/// `cfg`, the cross-platform core is [`DaemonBackend`]).
#[cfg(not(target_os = "windows"))]
pub fn spawn_pipe_server(_backend: Arc<DaemonBackend>) {}

#[cfg(target_os = "windows")]
pub fn spawn_pipe_server(backend: Arc<DaemonBackend>) {
    tauri::async_runtime::spawn(async move {
        let (Some(sid), Some(pipe_name)) =
            (pipe_name::current_user_sid(), pipe_name::current_pipe_name())
        else {
            warn!("cannot determine user SID; context-menu pipe server disabled");
            return;
        };
        info!("context-menu pipe server listening on {pipe_name}");
        use std::time::Duration;
        // Only the very first instance must be the one that creates the pipe,
        // so another process cannot pre-create it under our name. Back off
        // (2 s doubling to 60 s) if that keeps failing, e.g. name already taken.
        let mut delay = Duration::from_secs(2);
        let mut server = loop {
            match create_instance(&pipe_name, &sid, true) {
                Ok(s) => break s,
                Err(e) => {
                    warn!("named pipe create failed: {e}; retrying in {delay:?}");
                    tokio::time::sleep(delay).await;
                    delay = (delay * 2).min(Duration::from_secs(60));
                }
            }
        };
        loop {
            // Block until a client (the shell extension) connects.
            if let Err(e) = server.connect().await {
                warn!("named pipe connect failed: {e}");
                // Drop the broken instance and replace it.
                server = loop {
                    match create_instance(&pipe_name, &sid, false) {
                        Ok(s) => break s,
                        Err(e) => {
                            warn!("named pipe create failed: {e}; retrying shortly");
                            tokio::time::sleep(Duration::from_secs(2)).await;
                        }
                    }
                };
                continue;
            }
            // Create the next instance before handing off the connected one,
            // so the name never has zero instances.
            let connected = match create_instance(&pipe_name, &sid, false) {
                Ok(next) => std::mem::replace(&mut server, next),
                Err(e) => {
                    // Still serve the connected client, then recreate below.
                    warn!("named pipe create failed: {e}; retrying shortly");
                    let connected = server;
                    let backend = backend.clone();
                    tauri::async_runtime::spawn(async move {
                        serve_connection(connected, backend).await
                    });
                    server = loop {
                        tokio::time::sleep(Duration::from_secs(2)).await;
                        match create_instance(&pipe_name, &sid, false) {
                            Ok(s) => break s,
                            Err(e) => warn!("named pipe create failed: {e}; retrying shortly"),
                        }
                    };
                    continue;
                }
            };
            let backend = backend.clone();
            tauri::async_runtime::spawn(async move { serve_connection(connected, backend).await });
        }
    });
}

/// Create one pipe instance restricted (DACL) to SYSTEM and the current user.
#[cfg(target_os = "windows")]
fn create_instance(
    name: &str,
    sid: &str,
    first: bool,
) -> std::io::Result<tokio::net::windows::named_pipe::NamedPipeServer> {
    use tokio::net::windows::named_pipe::ServerOptions;
    use windows::core::HSTRING;
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};

    let sddl = HSTRING::from(format!("D:P(A;;GA;;;SY)(A;;GA;;;{sid})"));
    let mut sd = PSECURITY_DESCRIPTOR::default();
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(&sddl, SDDL_REVISION_1, &mut sd, None)
    }
    .map_err(std::io::Error::other)?;
    let mut sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.0,
        bInheritHandle: false.into(),
    };
    let res = unsafe {
        ServerOptions::new()
            .first_pipe_instance(first)
            .create_with_security_attributes_raw(name, &mut sa as *mut _ as *mut std::ffi::c_void)
    };
    unsafe {
        let _ = LocalFree(Some(HLOCAL(sd.0)));
    }
    res
}

#[cfg(target_os = "windows")]
async fn serve_connection(
    pipe: tokio::net::windows::named_pipe::NamedPipeServer,
    backend: Arc<DaemonBackend>,
) {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let (reader, mut writer) = tokio::io::split(pipe);
    let mut lines = BufReader::new(reader).lines();
    loop {
        let line = match lines.next_line().await {
            Ok(Some(l)) => l,
            Ok(None) => break,           // client closed
            Err(e) => { warn!("pipe read: {e}"); break; }
        };
        if line.trim().is_empty() {
            continue;
        }
        let resp = match serde_json::from_str::<contextmenu::Request>(&line) {
            Ok(req) => {
                let b = backend.clone();
                // CF hydrate/dehydrate (and Command spawns) can block — keep
                // them off the async executor threads.
                tokio::task::spawn_blocking(move || contextmenu::handle(req, b.as_ref()))
                    .await
                    .unwrap_or_else(|e| contextmenu::Response::Error { error: format!("worker panicked: {e}") })
            }
            Err(e) => contextmenu::Response::Error { error: format!("bad request: {e}") },
        };
        let mut bytes = match serde_json::to_vec(&resp) {
            Ok(b) => b,
            Err(e) => { warn!("encode response: {e}"); break; }
        };
        bytes.push(b'\n');
        if let Err(e) = writer.write_all(&bytes).await {
            warn!("pipe write: {e}");
            break;
        }
    }
}

/// Accept only absolute http(s) URLs for opening in a browser.
fn browser_url(url: &str) -> Result<&str, String> {
    let parsed = url::Url::parse(url).map_err(|e| format!("open url: invalid url: {e}"))?;
    match parsed.scheme() {
        "http" | "https" => Ok(url),
        other => Err(format!("open url: scheme `{other}` not allowed")),
    }
}

#[cfg(test)]
mod tests {
    use crate::db::SyncStatus;
    use super::*;

    #[test]
    fn browser_url_scheme_check() {
        assert!(browser_url("http://example.com/files").is_ok());
        assert!(browser_url("https://example.com/a?b=1&c=%20").is_ok());
        assert!(browser_url("file:///C:/Windows/notepad.exe").is_err());
        assert!(browser_url("javascript:alert(1)").is_err());
        assert!(browser_url("not a url").is_err());
        assert!(browser_url("").is_err());
    }

    fn root(path: &str) -> RootRef {
        RootRef {
            id: "r1".into(),
            local_path: path.into(),
            read_only: false,
            is_mount: false,
            server_root_id: "s1".into(),
            name: "Docs".into(),
        }
    }

    #[test]
    fn file_verbs_require_a_registered_sync_root() {
        let base = std::env::temp_dir();
        let inside = base.join("ps-root").join("a.txt");
        let outside = base.join("ps-other").join("a.txt");
        let roots = vec![root(&base.join("ps-root").to_string_lossy())];
        assert!(require_in_sync_root(&roots, &inside).is_ok());
        assert!(require_in_sync_root(&roots, &outside).is_err());
        assert!(require_in_sync_root(&[], &inside).is_err());
    }

    #[test]
    fn pipe_name_is_per_user() {
        assert_ne!(pipe_name::pipe_name_for_sid("S-1-5-21-1"), pipe_name::pipe_name_for_sid("S-1-5-21-2"));
    }

    #[test]
    fn an_nfd_file_is_located_under_its_rows_spelling() {
        let tmp = tempfile::tempdir().unwrap();
        let db = LocalDb::open(tmp.path().join("db.sqlite")).unwrap();
        let roots = vec![root(&tmp.path().to_string_lossy())];
        let file = tmp.path().join("cafe\u{0301}.txt");
        let rel = |db: &LocalDb| locate_row(db, &roots, &file).unwrap().relative_path;

        assert_eq!(rel(&db), "/caf\u{00E9}.txt");
        db.upsert_file("r1", "/cafe\u{0301}.txt", 1, 1, b"h", SyncStatus::Synced, None).unwrap();
        assert_eq!(rel(&db), "/cafe\u{0301}.txt", "a server path in NFD keeps its row");
    }
}
