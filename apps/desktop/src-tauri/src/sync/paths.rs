//! Path validation + manipulation helpers shared across the sync engine.
//!
//! All functions are self-contained and independent of `SyncEngine`, which
//! keeps them trivially testable. Most are pure; the ones that turn a DB or
//! server path into a local path (ADR-0099) read the filesystem and, where one
//! row has to be told apart from another, the DB.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use anyhow::Result;
use tracing::warn;
use unicode_normalization::UnicodeNormalization as _;

use crate::db::{LocalDb, LocalFile, SyncRootEntry};
use super::local_fs::{find, LocalFs, Location};

pub(super) fn find_root<'a>(roots: &'a [SyncRootEntry], path: &Path) -> Option<&'a SyncRootEntry> {
    roots.iter().find(|r| path.starts_with(&r.local_path))
}

/// Characters that are illegal in Windows file/folder names.
const WINDOWS_INVALID_CHARS: &[char] = &['<', '>', ':', '"', '/', '\\', '|', '?', '*'];

/// Returns `true` if `component` is a reserved Windows device name
/// (CON, PRN, AUX, NUL, CONIN$, CONOUT$, COM1-9, LPT1-9 and the superscript
/// forms COM¹-³ / LPT¹-³), case-insensitive, with or without an extension.
///
/// Windows resolves the device name from the part before the first dot after
/// stripping trailing spaces and dots, so `NUL .txt`, `nul.` and `Aux  .tar`
/// are all the device. The stem is therefore trimmed before comparing.
fn is_reserved_windows_name(component: &str) -> bool {
    let stem = component.split('.').next().unwrap_or("");
    let stem = stem.trim_end_matches([' ', '.']).to_ascii_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") {
        return true;
    }
    let mut chars = stem.chars();
    let prefix: String = chars.by_ref().take(3).collect();
    if prefix != "COM" && prefix != "LPT" {
        return false;
    }
    matches!(
        (chars.next(), chars.next()),
        (Some('1'..='9' | '\u{00B9}' | '\u{00B2}' | '\u{00B3}'), None)
    )
}

/// Canonical form of a server path: exactly one leading `/`, no empty
/// segments, no trailing `/`. Returns `None` for the root and for the empty
/// path (`""`, `"/"`, `"//"`), which must never be the target of a tombstone,
/// rename or download — they would address the whole sync folder.
///
/// Every server-supplied path goes through this before it is looked up in the
/// DB or joined onto the local base, so `//a`, `/a/` and `/a` can neither miss
/// the DB row nor slip past the "no DB row" branch as a different spelling.
pub(super) fn canonicalize_server_path(p: &str) -> Option<String> {
    let mut out = String::with_capacity(p.len() + 1);
    for seg in p.split('/').filter(|s| !s.is_empty()) {
        out.push('/');
        out.push_str(seg);
    }
    (!out.is_empty()).then_some(out)
}

/// Returns `true` if the server path is safe to join onto a local base on any
/// platform: no `.`/`..` segments and no segment containing a backslash, ':'
/// or NUL. Empty segments (from `//`) are ignored.
pub(super) fn is_safe_server_path(p: &str) -> bool {
    p.split('/').filter(|s| !s.is_empty()).all(|seg| {
        seg != "." && seg != ".." && !seg.contains(['\\', ':', '\0'])
    })
}

/// Returns `true` if any path component contains a Windows-invalid character.
pub(super) fn has_windows_invalid_chars(server_path: &str) -> bool {
    server_path.split('/').filter(|s| !s.is_empty()).any(|component| {
        component.chars().any(|c| WINDOWS_INVALID_CHARS.contains(&c))
            || is_reserved_windows_name(component)
            // Windows also forbids trailing dots/spaces in component names.
            || component.ends_with('.')
            || component.ends_with(' ')
    })
}

/// Returns `true` when `component` collides case-insensitively with an
/// existing entry in `parent_dir` but differs in exact spelling.
fn case_collision(parent_dir: &Path, component: &str) -> bool {
    let Ok(entries) = std::fs::read_dir(parent_dir) else { return false };
    // Compared in NFC: the on-disk name may be spelled NFD (ADR-0099), which
    // must neither hide a difference in case nor count as one.
    let component = composed(component.into());
    let lower = component.to_lowercase();
    entries
        .filter_map(|e| e.ok())
        .any(|e| {
            let name = e.file_name();
            let name = composed(name.to_string_lossy());
            name.to_lowercase() == lower && name != component
        })
}

/// `name` in NFC; an ASCII name already is, and is passed through untouched.
fn composed(name: Cow<'_, str>) -> Cow<'_, str> {
    if name.is_ascii() { name } else { Cow::Owned(name.nfc().collect()) }
}

/// A platform problem with a server-side path, discovered before we touch the
/// filesystem. The UI translates `code()` and renders `params()`; `blocking()`
/// decides whether the file is skipped (illegal on this platform) or synced
/// anyway with only a warning (a long path may still succeed with
/// the Windows Long Path option enabled).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PathIssue {
    /// A path component contains characters Windows forbids. Blocking.
    InvalidChars,
    /// A component collides case-insensitively with an existing entry. Blocking.
    CaseCollision,
    /// The full local path is longer than the applicable limit (255 without
    /// Long Paths, 32 767 with them). Non-blocking.
    TooLong { len: usize, limit: usize },
}

impl PathIssue {
    /// Stable machine code the UI maps to a translated message.
    pub(super) fn code(&self) -> &'static str {
        match self {
            PathIssue::InvalidChars  => "invalid_chars",
            PathIssue::CaseCollision => "case_collision",
            PathIssue::TooLong { .. } => "path_too_long",
        }
    }

    /// Whether the file is skipped (`true`) or synced with only a warning
    /// (`false`, e.g. a long path that may still work with Long Path enabled).
    pub(super) fn blocking(&self) -> bool {
        matches!(self, PathIssue::InvalidChars | PathIssue::CaseCollision)
    }

    /// Interpolation parameters for the translated message. Only `TooLong`
    /// carries values (`len`, `limit`); the others render a static string.
    pub(super) fn params(&self) -> serde_json::Value {
        match self {
            PathIssue::TooLong { len, limit } => serde_json::json!({ "len": len, "limit": limit }),
            _ => serde_json::json!({}),
        }
    }
}

/// Checks a server-side path for platform problems before downloading.
/// Returns the first applicable [`PathIssue`], prioritising blocking issues
/// (illegal characters, case collision) over the non-blocking length warning:
/// a path that cannot be created at all should surface the real blocker, not a
/// length hint. Returns `None` when the path is fine on this platform.
///
/// `long_paths` is whether Windows Long Paths are enabled; the length limit is
/// then the NTFS ceiling ([`WINDOWS_LONG_PATH_LIMIT`]) instead of
/// [`WINDOWS_PATH_LIMIT`].
pub(super) fn check_server_path(base: &Path, server_path: &str, long_paths: bool) -> Option<PathIssue> {
    check_server_path_on(base, server_path, long_paths, cfg!(target_os = "windows"))
}

/// [`check_server_path`] with the platform made explicit, so the Windows rules
/// are testable on every host.
pub(super) fn check_server_path_on(
    base: &Path, server_path: &str, long_paths: bool, windows: bool,
) -> Option<PathIssue> {
    // Unsafe segments are rejected on every platform. Blocking.
    if !is_safe_server_path(server_path) {
        return Some(PathIssue::InvalidChars);
    }
    if !windows {
        return None;
    }

    // Windows-invalid characters and device names. Blocking.
    if has_windows_invalid_chars(server_path) {
        return Some(PathIssue::InvalidChars);
    }

    // Case-sensitivity collision (case-insensitive FS). Blocking.
    let mut dir = base.to_path_buf();
    let mut components = server_path.split('/').filter(|s| !s.is_empty()).peekable();
    while let Some(component) = components.next() {
        if case_collision(&dir, component) {
            return Some(PathIssue::CaseCollision);
        }
        if components.peek().is_some() {
            dir = resolve(&dir, component, false).unwrap_or_else(|_| dir.join(component));
        }
    }

    // Path length — MAX_PATH is a Windows concern. Non-blocking.
    let limit = if long_paths { WINDOWS_LONG_PATH_LIMIT } else { WINDOWS_PATH_LIMIT };
    if let Some(len) = exceeds_path_limit(base, server_path, limit) {
        return Some(PathIssue::TooLong { len, limit });
    }

    None
}

/// Single gate for every server-supplied path that is about to be applied
/// (feed entries including tombstones, rename sources and targets, prefix
/// moves): canonicalises, rejects root/empty, and runs the platform checks.
/// Returns the canonical path, or `None` when the path must not be applied.
/// Non-blocking issues (path length) pass.
pub(super) fn vet_server_path(base: &Path, raw: &str, long_paths: bool) -> Option<String> {
    vet_server_path_on(base, raw, long_paths, cfg!(target_os = "windows"))
}

pub(super) fn vet_server_path_on(base: &Path, raw: &str, long_paths: bool, windows: bool) -> Option<String> {
    let canon = canonicalize_server_path(raw)?;
    match check_server_path_on(base, &canon, long_paths, windows) {
        Some(issue) if issue.blocking() => None,
        _ => Some(canon),
    }
}

/// Convert a local filesystem path to a server-relative path string.
/// Normalises Unicode to NFC so paths from different platforms (macOS NFD,
/// Windows NFC/UTF-16) compare correctly.
pub(super) fn relative_path(base: &Path, path: &Path) -> Result<String> {
    // NFC-normalise so macOS NFD filenames stored in the DB match NFC paths
    // received from other clients or the server.
    Ok(raw_relative_path(base, path)?.nfc().collect())
}

/// [`relative_path`] with the names spelled exactly as they are on disk.
pub(super) fn raw_relative_path(base: &Path, path: &Path) -> Result<String> {
    let rel = path.strip_prefix(base)
        .map_err(|_| anyhow::anyhow!("path not under base"))?
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("non-UTF8 path"))?
        .replace('\\', "/");
    Ok(format!("/{rel}"))
}

fn plain_join(base: &Path, rel: &str) -> PathBuf {
    rel.split('/').filter(|s| !s.is_empty())
        .fold(base.to_path_buf(), |dir, part| dir.join(part))
}

fn is_not_there(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory)
}

/// Whether an entry (of any kind, links not followed) exists at `path`. Only
/// "nothing there" is `false`; every other failure is an error, so that it can
/// never be mistaken for a deletion.
fn entry_exists(path: &Path) -> io::Result<bool> {
    #[cfg(test)]
    count_access();
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if is_not_there(&e) => Ok(false),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
thread_local! {
    /// Looks at the file system by path resolution, for the tests that bound
    /// what a pass over every row costs.
    pub(super) static ACCESSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn count_access() {
    ACCESSES.with(|n| n.set(n.get() + 1));
}

/// A path below the sync root that is, or lies behind, a link (ADR-0105).
#[derive(Debug)]
struct BehindLink(PathBuf);

impl std::fmt::Display for BehindLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "not synced, behind a link: {}", self.0.display())
    }
}

impl std::error::Error for BehindLink {}

/// The first link on the way from `base` down to `path`, `path` included;
/// `base` itself may be one. A link is what Rust calls a symlink: a symlink,
/// and on Windows every name-surrogate reparse point (junction, mount point).
/// Cloud Files placeholders are reparse points too, but no surrogates.
pub(super) fn link_below(base: &Path, path: &Path) -> io::Result<Option<PathBuf>> {
    let Ok(below) = path.strip_prefix(base) else { return Ok(None) };
    let mut at = base.to_path_buf();
    for part in below.components() {
        at.push(part);
        #[cfg(test)]
        count_access();
        match std::fs::symlink_metadata(&at) {
            Ok(meta) if meta.file_type().is_symlink() => return Ok(Some(at)),
            Ok(_) => {}
            Err(e) if is_not_there(&e) => break,
            Err(e) => return Err(e),
        }
    }
    Ok(None)
}

/// Whether `error` says that a path is, or lies behind, a link.
pub(super) fn is_behind_link(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|e| e.is::<BehindLink>())
}

/// Links are not synced (ADR-0105). What rows there are at and below `link`
/// are forgotten, so that none of them can ever be taken for a deletion: the
/// server keeps what it has. Not those whose file stands elsewhere in the sync
/// folder without a row: it was moved away before the link took its place, and
/// its row follows it.
fn forget_link(db: &LocalDb, fs: &dyn LocalFs, root_id: &str, base: &Path, link: &Path) -> Result<()> {
    static REPORTED: Mutex<Option<HashSet<PathBuf>>> = Mutex::new(None);
    if REPORTED.lock().is_ok_and(|mut seen| {
        seen.get_or_insert_default().insert(link.to_path_buf())
    }) {
        warn!("not synced: '{}' is a link", link.display());
    }
    let key = row_key(db, root_id, base, link)?;
    let _gate = db.gate();
    let mut rows = db.list_rows_under(root_id, &key)?;
    rows.extend(db.get_file(root_id, &key)?);
    // Folders before what is in them.
    rows.sort_by(|a, b| a.path.cmp(&b.path));
    let mut moved_folders: Vec<String> = Vec::new();
    let mut gone = Vec::new();
    for row in &rows {
        // What is in a moved folder goes with it.
        if moved_folders.iter().any(|d| row.path.strip_prefix(d).is_some_and(|r| r.starts_with('/'))) {
            continue;
        }
        if !moved_away(db, fs, root_id, base, row)? {
            gone.push(&row.path);
        } else if row.is_dir {
            moved_folders.push(row.path.clone());
        }
    }
    if gone.len() == rows.len() {
        return db.forget_subtree(root_id, &key);
    }
    for path in gone {
        db.delete_file_record(root_id, path)?;
    }
    Ok(())
}

/// Whether the file of `row`, whose path leads through a link, is elsewhere in
/// the sync folder and no row knows it there yet.
fn moved_away(db: &LocalDb, fs: &dyn LocalFs, root_id: &str, base: &Path, row: &LocalFile) -> Result<bool> {
    let Some(identity) = row.file_identity.as_deref().filter(|_| fs.can_locate()) else { return Ok(false) };
    let Location::At(found) = find(fs, base, identity) else { return Ok(false) };
    if !found.starts_with(base) || link_below(base, &found)?.is_some() {
        return Ok(false);
    }
    Ok(db.get_file(root_id, &row_key(db, root_id, base, &found)?)?.is_none())
}

/// Whether `path` is or lies behind a link; its rows are forgotten then, see
/// [`forget_link`].
pub(super) fn skip_linked(
    db: &LocalDb, fs: &dyn LocalFs, root_id: &str, base: &Path, path: &Path,
) -> Result<bool> {
    let Some(link) = link_below(base, path)? else { return Ok(false) };
    forget_link(db, fs, root_id, base, &link)?;
    Ok(true)
}

/// [`skip_linked`] for a DB or server path. Other reasons for which it cannot
/// be resolved are left to the caller.
pub(super) fn skip_linked_rel(
    db: &LocalDb, fs: &dyn LocalFs, root_id: &str, base: &Path, rel: &str,
) -> Result<bool> {
    let Err(e) = resolve_row_path(db, root_id, base, rel) else { return Ok(false) };
    let Some(BehindLink(link)) = e.get_ref().and_then(|e| e.downcast_ref()) else { return Ok(false) };
    forget_link(db, fs, root_id, base, link)?;
    Ok(true)
}

/// `path`, unless it leads through a link: nothing the server asks for is
/// written, moved or removed through one.
fn refuse_links(base: &Path, path: PathBuf) -> io::Result<PathBuf> {
    match link_below(base, &path)? {
        Some(link) => Err(io::Error::other(BehindLink(link))),
        None => Ok(path),
    }
}

/// Turn a DB/server path into the local path of the entry it names (ADR-0099).
///
/// Rows and server paths are NFC, but the name on disk may be NFD, which
/// Windows and Linux treat as a different name. The exact spelling always
/// wins. Otherwise an NFC component also matches any name whose NFC form
/// equals it: the NFD spelling first, then the rest in name order. A component
/// that is not NFC itself only matches exactly.
///
/// Where nothing exists, the result is the path to create: below the deepest
/// existing directory in its on-disk spelling, the remainder as given. An
/// error means the filesystem did not answer, or that the path leads through a
/// link (ADR-0105), never that the file is gone.
pub(crate) fn resolve_local_path(base: &Path, rel: &str) -> io::Result<PathBuf> {
    refuse_links(base, resolve(base, rel, true)?)
}

/// The non-ASCII names of the directories listed during one resolution, so
/// that none is listed twice.
type Listings = HashMap<PathBuf, Vec<String>>;

/// [`resolve_local_path`]; without `search` only the exact and the NFD spelling
/// are tried, which costs a stat each and never lists a directory.
fn resolve(base: &Path, rel: &str, search: bool) -> io::Result<PathBuf> {
    let plain = plain_join(base, rel);
    if rel.is_ascii() || entry_exists(&plain)? {
        return Ok(plain);
    }
    let parts: Vec<&str> = rel.split('/').filter(|s| !s.is_empty()).collect();
    let mut listings = search.then(Listings::new);
    if let Some(found) = find_existing(base, base, &parts, &mut listings)? {
        return Ok(found);
    }

    let mut dir = base.to_path_buf();
    let mut rest = parts.as_slice();
    while let Some((part, tail)) = rest.split_first() {
        let mut spellings = quick_spellings(base, &dir, part)?;
        if spellings.is_empty() {
            spellings = scanned_spellings(base, &dir, part, &mut listings)?;
        }
        let Some(found) = spellings.into_iter().next() else { break };
        dir = found;
        rest = tail;
    }
    Ok(rest.iter().fold(dir, |dir, part| dir.join(part)))
}

/// The existing entry `parts` names below `dir`. Backtracks, because two
/// directories can differ in normalisation only and each hold different files.
/// A directory is only listed when the exact and the NFD spelling led nowhere.
fn find_existing(
    root: &Path, dir: &Path, parts: &[&str], listings: &mut Option<Listings>,
) -> io::Result<Option<PathBuf>> {
    let Some((part, rest)) = parts.split_first() else {
        return Ok(Some(dir.to_path_buf()));
    };
    for candidate in quick_spellings(root, dir, part)? {
        if let Some(found) = find_existing(root, &candidate, rest, listings)? {
            return Ok(Some(found));
        }
    }
    for candidate in scanned_spellings(root, dir, part, listings)? {
        if let Some(found) = find_existing(root, &candidate, rest, listings)? {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

/// Whether other spellings may stand in for this component.
fn has_other_spellings(part: &str) -> bool {
    !part.is_ascii() && part.nfc().eq(part.chars())
}

/// The exact and the NFD spelling, as far as they exist: one stat each.
fn quick_spellings(root: &Path, dir: &Path, part: &str) -> io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    let exact = dir.join(part);
    if entry_exists(&exact)? {
        found.push(exact);
    }
    let decomposed: String = part.nfd().collect();
    if has_other_spellings(part) && decomposed != part {
        let candidate = dir.join(&decomposed);
        if entry_exists(&candidate)? {
            ensure_stays_inside(root, &candidate)?;
            found.push(candidate);
        }
    }
    Ok(found)
}

/// Every further spelling of `part` in `dir`, found by listing it. Nothing
/// without `listings`.
fn scanned_spellings(
    root: &Path, dir: &Path, part: &str, listings: &mut Option<Listings>,
) -> io::Result<Vec<PathBuf>> {
    let Some(listings) = listings.as_mut().filter(|_| has_other_spellings(part)) else {
        return Ok(Vec::new());
    };
    if !listings.contains_key(dir) {
        listings.insert(dir.to_path_buf(), non_ascii_names(dir)?);
    }
    let decomposed: String = part.nfd().collect();
    let mut names: Vec<&String> = listings[dir].iter()
        .filter(|name| *name != part && **name != decomposed && name.nfc().eq(part.chars()))
        .collect();
    names.sort();
    names.into_iter()
        .map(|name| {
            let candidate = dir.join(name);
            ensure_stays_inside(root, &candidate)?;
            Ok(candidate)
        })
        .collect()
}

/// The names in `dir` that can be another spelling of something: an ASCII name
/// never is.
fn non_ascii_names(dir: &Path) -> io::Result<Vec<String>> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if is_not_there(&e) => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut names = Vec::new();
    for entry in entries {
        let Ok(name) = entry?.file_name().into_string() else { continue };
        if !name.is_ascii() {
            names.push(name);
        }
    }
    Ok(names)
}

/// A link reached through another spelling must not lead out of the sync root:
/// a plain join would never have followed it.
fn ensure_stays_inside(root: &Path, candidate: &Path) -> io::Result<()> {
    if !std::fs::symlink_metadata(candidate)?.file_type().is_symlink() {
        return Ok(());
    }
    let inside = std::fs::canonicalize(candidate)
        .and_then(|target| Ok(target.starts_with(std::fs::canonicalize(root)?)))
        .unwrap_or(false);
    if inside {
        return Ok(());
    }
    Err(io::Error::other(format!("link leads outside the sync root: {}", candidate.display())))
}

/// [`resolve_local_path`] for the row `rel`: a file that has a row under its
/// exact on-disk spelling is not handed to a second row (ADR-0099). Such a pair
/// needs a server path in NFD, which is kept as sent.
///
/// Directories are only listed for a path that has a row. Without one (every
/// first download) nothing can be taken for deleted, and listing the parent
/// each time would grow quadratically.
pub(crate) fn resolve_row_path(
    db: &LocalDb, root_id: &str, base: &Path, rel: &str,
) -> io::Result<PathBuf> {
    refuse_links(base, spell_row_path(db, root_id, base, rel)?)
}

/// [`resolve_row_path`] without the check for links, which costs a stat per
/// level: only for looking at an entry, never for anything that reads its
/// content or changes it (ADR-0105).
pub(super) fn spell_row_path(
    db: &LocalDb, root_id: &str, base: &Path, rel: &str,
) -> io::Result<PathBuf> {
    let tracked = !rel.is_ascii()
        && db.get_file(root_id, rel).map_err(io::Error::other)?.is_some();
    let path = resolve(base, rel, tracked)?;
    if !rel.is_ascii() {
        let raw = raw_relative_path(base, &path).map_err(io::Error::other)?;
        if raw.trim_start_matches('/') != rel.trim_start_matches('/')
            && db.get_file(root_id, &raw).map_err(io::Error::other)?.is_some()
        {
            return Ok(plain_join(base, rel));
        }
    }
    Ok(path)
}

/// The DB key of an on-disk path: the NFC form, unless a row already carries
/// the exact spelling (a path the server holds in NFD).
pub(super) fn row_key(db: &LocalDb, root_id: &str, base: &Path, path: &Path) -> Result<String> {
    let raw = raw_relative_path(base, path)?;
    let normalised: String = raw.nfc().collect();
    if raw != normalised && db.get_file(root_id, &raw)?.is_some() {
        return Ok(raw);
    }
    Ok(normalised)
}

/// Whether the entry at `path` is the one the row `key` stands for. Of two
/// names that differ in normalisation only, one is; staging the other as well
/// would let hash and size of the row flip back and forth.
pub(super) fn is_row_file(base: &Path, path: &Path, key: &str) -> bool {
    if raw_relative_path(base, path).is_ok_and(|raw| raw == key) {
        return true;
    }
    let target = match resolve_local_path(base, key) {
        Ok(target) => target,
        Err(e) => {
            warn!("cannot resolve '{key}': {e}");
            return false;
        }
    };
    // By identity too: on macOS both spellings open the same file.
    if target == path
        || matches!(
            (crate::identity::read(&target), crate::identity::read(path)),
            (Ok(a), Ok(b)) if a == b
        )
    {
        return true;
    }
    static REPORTED: Mutex<Option<HashSet<PathBuf>>> = Mutex::new(None);
    if target.exists()
        && REPORTED.lock().is_ok_and(|mut seen| {
            seen.get_or_insert_default().insert(path.to_path_buf())
        })
    {
        warn!(
            "not synced: '{}' differs from '{}' only in Unicode normalisation",
            path.display(), target.display(),
        );
    }
    false
}

/// Whether applying the server path `rel`, spelled other than NFC, would write
/// onto the file the NFC row has under exactly this spelling. It has no row of
/// its own yet, so the file is the NFC row's and must be left to it.
pub(super) fn takes_over_nfc_file(
    db: &LocalDb, root_id: &str, base: &Path, rel: &str,
) -> Result<bool> {
    let normalised: String = rel.nfc().collect();
    if normalised == rel
        || db.get_file(root_id, rel)?.is_some()
        || db.get_file(root_id, &normalised)?.is_none()
    {
        return Ok(false);
    }
    let own = plain_join(base, rel);
    match resolve_local_path(base, &normalised) {
        Ok(found) => Ok(found == own && entry_exists(&own)?),
        // Behind a link nothing is written anyway.
        Err(e) if is_behind_link(&e) => Ok(false),
        Err(e) => Err(e.into()),
    }
}

/// The row's file when it is still on disk under a spelling other than the one
/// a watcher event reported as removed: a rename that only changed the
/// normalisation, or the removal of a second spelling.
pub(super) fn surviving_spelling(
    db: &LocalDb, root_id: &str, base: &Path, rel: &str, removed: &Path,
) -> io::Result<Option<PathBuf>> {
    if rel.is_ascii() {
        return Ok(None);
    }
    let target = resolve_row_path(db, root_id, base, rel)?;
    Ok((target != removed && entry_exists(&target)?).then_some(target))
}

/// Remove a local path — file or directory. Returns `true` if anything was
/// removed, `false` if the path didn't exist. Directories are removed
/// recursively so cascade-deletes (parent before children) propagate fully.
pub(crate) fn remove_local_entry(local_path: &Path) -> Result<bool> {
    if !local_path.exists() {
        return Ok(false);
    }
    if local_path.is_dir() {
        std::fs::remove_dir_all(local_path)?;
    } else {
        std::fs::remove_file(local_path)?;
    }
    Ok(true)
}

/// Threshold (in characters) above which a full local path is flagged as a
/// path-length warning. Windows' classic `MAX_PATH` is 260 for the whole
/// absolute path; we warn a little earlier so users have head-room. Only used
/// when Windows Long Paths are NOT enabled; otherwise
/// [`WINDOWS_LONG_PATH_LIMIT`] applies.
pub(super) const WINDOWS_PATH_LIMIT: usize = 255;

/// NTFS/Win32 path ceiling (in UTF-16 units) with Long Paths enabled.
pub(super) const WINDOWS_LONG_PATH_LIMIT: usize = 32_767;

/// Length of the full local path (`base` + `server_path`) when it exceeds
/// `limit`, otherwise `None`. Pure and platform-agnostic so the decision is
/// testable everywhere; callers gate the actual warning on Windows.
pub(super) fn exceeds_path_limit(base: &Path, server_path: &str, limit: usize) -> Option<usize> {
    let full = base.join(server_path.trim_start_matches('/'));
    let len = full.as_os_str().to_string_lossy().chars().count();
    (len > limit).then_some(len)
}

/// When we would write to `original` but it already exists with different
/// content, append a conflict suffix so the local copy can be inspected.
pub(super) fn make_conflict_path(original: &Path) -> PathBuf {
    let stem = original.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
    let ext  = original.extension().and_then(|e| e.to_str()).unwrap_or("");
    let ts   = chrono::Local::now().format("%Y%m%d_%H%M%S");
    let name = if ext.is_empty() {
        format!("{stem}.conflict.{ts}")
    } else {
        format!("{stem}.conflict.{ts}.{ext}")
    };
    original.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::SyncStatus;
    use crate::test_support::sync_root;

    fn root(id: &str, local_path: &str) -> SyncRootEntry {
        SyncRootEntry {
            name:           "n".to_string(),
            server_root_id: "srv".to_string(),
            ..sync_root(id, local_path)
        }
    }

    // find_root picks the root whose local_path prefixes the watcher event's
    // absolute path, so events under two sibling roots resolve independently.
    #[test]
    fn find_root_matches_by_local_path_prefix() {
        let roots = vec![root("r1", "C:/Sync/A"), root("r2", "C:/Sync/B")];
        let hit = find_root(&roots, Path::new("C:/Sync/B/doc.txt")).expect("must match root B");
        assert_eq!(hit.id, "r2");
    }

    // A path outside every configured root (e.g. a stray watcher event after a
    // root was just removed) must not fall through to an unrelated root.
    #[test]
    fn find_root_returns_none_for_unrelated_path() {
        let roots = vec![root("r1", "C:/Sync/A")];
        assert!(find_root(&roots, Path::new("C:/Elsewhere/doc.txt")).is_none());
    }

    #[test]
    fn has_windows_invalid_chars_detects_forbidden_characters() {
        assert!(has_windows_invalid_chars("/folder/na?me.txt"));
        assert!(has_windows_invalid_chars("/a:b"));
        assert!(!has_windows_invalid_chars("/normal/path/file.txt"));
    }

    // Windows also forbids a component ending in '.' or ' ', even without any
    // of the reserved characters — silently truncated/rejected by the shell.
    #[test]
    fn has_windows_invalid_chars_flags_trailing_dot_or_space() {
        assert!(has_windows_invalid_chars("/folder./file.txt"));
        assert!(has_windows_invalid_chars("/folder /file.txt"));
        assert!(!has_windows_invalid_chars("/folder/file.txt"));
    }

    #[test]
    fn unsafe_server_paths_are_blocked_on_all_platforms() {
        for p in ["/../x", "/a/../../x", "/a/./b", "C:/x", "/a:b", "/a\\..\\b"] {
            assert!(!is_safe_server_path(p), "must be unsafe: {p}");
            let issue = check_server_path(Path::new("/base"), p, false).expect(p);
            assert!(issue.blocking(), "must block: {p}");
        }
        for p in ["/a/b.txt", "/Super Mario Bros..nes", "//a//b"] {
            assert!(is_safe_server_path(p), "must be safe: {p}");
        }
    }

    #[test]
    fn has_windows_invalid_chars_flags_reserved_device_names() {
        for p in ["/CON", "/a/nul.txt", "/Aux.tar.gz", "/com1", "/LPT9.log"] {
            assert!(has_windows_invalid_chars(p), "must be reserved: {p}");
        }
        for p in ["/console", "/COM0", "/COM10", "/a/lpt.txt"] {
            assert!(!has_windows_invalid_chars(p), "must be allowed: {p}");
        }
    }

    // Audit #46: the device-name list is wider than CON/PRN/AUX/NUL/COM1-9/LPT1-9,
    // and Windows strips trailing spaces/dots before it decides.
    #[test]
    fn reserved_windows_names_cover_console_superscripts_and_trailing_blanks() {
        for p in [
            "/CONIN$", "/conout$", "/CONOUT$.txt",
            "/COM\u{b9}", "/com\u{b2}.log", "/LPT\u{b3}", "/lpt\u{b9}.txt",
            "/NUL .txt", "/nul  .tar.gz", "/Aux .x", "/com1 ", "/a/PRN .",
        ] {
            assert!(has_windows_invalid_chars(p), "must be reserved: {p:?}");
        }
        for p in ["/CONIN", "/COM\u{b9}0", "/COM\u{b9}\u{b2}", "/NULL.txt", "/xNUL .txt", "/CON-1"] {
            assert!(!has_windows_invalid_chars(p), "must be allowed: {p:?}");
        }
    }

    // Audit #46: tombstones, renames and moves go through the same gate as
    // downloads, so a name that cannot be created cannot be deleted/moved to.
    #[test]
    fn windows_name_rules_apply_to_every_kind_of_server_path() {
        let base = Path::new("/base");
        for p in ["/NUL .txt", "/a/CONOUT$", "/COM\u{b2}/x", "/dir./f", "/f:x"] {
            assert_eq!(vet_server_path_on(base, p, false, true), None, "windows must refuse {p:?}");
        }
        assert_eq!(vet_server_path_on(base, "/NUL .txt", false, false).as_deref(), Some("/NUL .txt"));
    }

    // Audit #2: spellings of the root or of an empty path never survive.
    #[test]
    fn canonicalize_server_path_normalises_and_refuses_root() {
        for p in ["/", "", "//", "///"] {
            assert_eq!(canonicalize_server_path(p), None, "{p:?} addresses the sync root");
            for windows in [false, true] {
                assert_eq!(vet_server_path_on(Path::new("/base"), p, false, windows), None);
            }
        }
        assert_eq!(canonicalize_server_path("//a").as_deref(), Some("/a"));
        assert_eq!(canonicalize_server_path("/a/").as_deref(), Some("/a"));
        assert_eq!(canonicalize_server_path("/a//b/").as_deref(), Some("/a/b"));
        assert_eq!(canonicalize_server_path("a/b").as_deref(), Some("/a/b"));
        assert_eq!(canonicalize_server_path("/A").as_deref(), Some("/A"), "case is preserved");
        assert_eq!(vet_server_path_on(Path::new("/base"), "/a/../b", false, false), None);
    }

    // Audit #2: on case-insensitive filesystems `/A` resolves to `/a`; the
    // Windows gate refuses a tombstone spelled differently from what exists.
    #[test]
    fn differently_spelled_path_is_refused_on_windows() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("a")).unwrap();
        std::fs::write(tmp.path().join("a/f.txt"), b"x").unwrap();
        assert_eq!(vet_server_path_on(tmp.path(), "/A/f.txt", false, true), None);
        assert_eq!(vet_server_path_on(tmp.path(), "/a/f.txt", false, true).as_deref(), Some("/a/f.txt"));
    }

    #[test]
    fn make_conflict_path_inserts_conflict_infix_before_extension() {
        let original = Path::new("C:/Sync/notes.txt");
        let p = make_conflict_path(original);
        assert_eq!(p.parent(), original.parent(), "must stay in the same directory");
        let name = p.file_name().unwrap().to_string_lossy();
        assert!(name.starts_with("notes.conflict."), "unexpected: {name}");
        assert!(name.ends_with(".txt"), "extension must be preserved: {name}");
    }

    // A file with no extension still gets a well-formed conflict name (no
    // trailing dot with nothing after it).
    #[test]
    fn make_conflict_path_handles_extensionless_file() {
        let original = Path::new("C:/Sync/README");
        let p = make_conflict_path(original);
        let name = p.file_name().unwrap().to_string_lossy();
        assert!(name.starts_with("README.conflict."), "unexpected: {name}");
        assert!(!name.ends_with('.'), "must not leave a trailing dot: {name}");
    }

    #[test]
    fn exceeds_path_limit_flags_long_full_path() {
        let base = Path::new("C:/Users/x/Sync");
        let long = format!("/{}", "a".repeat(300));
        assert_eq!(
            exceeds_path_limit(base, &long, WINDOWS_PATH_LIMIT),
            Some(base.join("a".repeat(300)).as_os_str().to_string_lossy().chars().count()),
        );
    }

    #[test]
    fn exceeds_path_limit_ignores_short_path() {
        let base = Path::new("C:/Sync");
        assert_eq!(exceeds_path_limit(base, "/notes.txt", WINDOWS_PATH_LIMIT), None);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn too_long_issue_is_non_blocking_with_length_params() {
        let base = Path::new("C:/Users/x/Sync");
        let long = format!("/{}.txt", "a".repeat(300));
        let issue = check_server_path(base, &long, false).expect("long path must warn");
        assert_eq!(issue.code(), "path_too_long");
        assert!(!issue.blocking(), "path length must not block the sync");
        assert_eq!(issue.params()["limit"], WINDOWS_PATH_LIMIT);
        assert!(issue.params()["len"].as_u64().unwrap() > WINDOWS_PATH_LIMIT as u64);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn long_path_is_not_flagged_when_long_paths_enabled() {
        let base = Path::new("C:/Users/x/Sync");
        let long = format!("/{}.txt", "a".repeat(300));
        assert!(check_server_path(base, &long, true).is_none());
        let issue = check_server_path(base, &long, false).expect("must warn without long paths");
        assert_eq!(issue.code(), "path_too_long");
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn blocking_issues_still_reported_with_long_paths() {
        let base = Path::new("C:/Sync");
        let long_illegal = format!("/{}?.txt", "a".repeat(300));
        let issue = check_server_path(base, &long_illegal, true).expect("illegal path must warn");
        assert_eq!(issue.code(), "invalid_chars");
        assert!(issue.blocking());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn invalid_chars_take_priority_over_length_and_block() {
        let base = Path::new("C:/Sync");
        // Long *and* illegal (`?`): the blocking issue wins so we never emit a
        // non-blocking warning for a path that also cannot be created at all.
        let long_illegal = format!("/{}?.txt", "a".repeat(300));
        let issue = check_server_path(base, &long_illegal, false).expect("illegal path must warn");
        assert_eq!(issue.code(), "invalid_chars");
        assert!(issue.blocking());
    }

    const NFC: &str = "caf\u{00E9}";
    const NFD: &str = "cafe\u{0301}";

    fn put(base: &Path, rel: &str) -> PathBuf {
        let path = base.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, rel.as_bytes()).unwrap();
        path
    }

    fn resolve(base: &Path, rel: &str) -> PathBuf {
        resolve_local_path(base, rel).unwrap()
    }

    #[test]
    fn resolves_ascii_and_exact_paths_as_a_plain_join() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        assert_eq!(resolve(base, "/a/b.txt"), base.join("a/b.txt"));
        put(base, &format!("{NFC}.txt"));
        put(base, &format!("{NFD}.txt"));
        assert_eq!(resolve(base, &format!("/{NFC}.txt")), base.join(format!("{NFC}.txt")),
            "the exact spelling wins over its twin");
        assert_eq!(resolve(base, &format!("/{NFD}.txt")), base.join(format!("{NFD}.txt")));
    }

    #[test]
    fn resolves_an_nfd_file() {
        let tmp = tempfile::tempdir().unwrap();
        let file = put(tmp.path(), &format!("{NFD}.txt"));
        assert_eq!(resolve(tmp.path(), &format!("/{NFC}.txt")), file);
    }

    #[test]
    fn resolves_an_ascii_file_below_an_nfd_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let file = put(tmp.path(), &format!("{NFD}/sub/a.txt"));
        assert_eq!(resolve(tmp.path(), &format!("/{NFC}/sub/a.txt")), file);
    }

    #[test]
    fn resolves_a_mixed_spelling() {
        let tmp = tempfile::tempdir().unwrap();
        // First letter composed, second decomposed: neither NFC nor NFD.
        let file = put(tmp.path(), "\u{00E4}-o\u{0308}.txt");
        assert_eq!(resolve(tmp.path(), "/\u{00E4}-\u{00F6}.txt"), file);
    }

    #[test]
    fn a_mixed_spelling_is_only_searched_for_a_path_with_a_row() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("root");
        let file = put(&base, "\u{00E4}-o\u{0308}.txt");
        let db = LocalDb::open(tmp.path().join("db.sqlite")).unwrap();
        let rel = "/\u{00E4}-\u{00F6}.txt";

        assert_eq!(resolve_row_path(&db, "r", &base, rel).unwrap(), base.join(&rel[1..]));
        db.upsert_file("r", rel, 1, 1, b"h", SyncStatus::Synced, None).unwrap();
        assert_eq!(resolve_row_path(&db, "r", &base, rel).unwrap(), file);
    }

    #[test]
    fn a_missing_path_is_the_plain_join() {
        let tmp = tempfile::tempdir().unwrap();
        let rel = format!("/{NFC}/{NFC}.txt");
        assert_eq!(resolve(tmp.path(), &rel), tmp.path().join(&rel[1..]));
    }

    #[test]
    fn a_new_file_goes_into_the_existing_nfd_directory() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join(NFD)).unwrap();
        assert_eq!(
            resolve(tmp.path(), &format!("/{NFC}/new/{NFC}.txt")),
            tmp.path().join(NFD).join("new").join(format!("{NFC}.txt")),
        );
    }

    #[test]
    fn twin_directories_each_keep_their_own_files_reachable() {
        let tmp = tempfile::tempdir().unwrap();
        let only_nfd = put(tmp.path(), &format!("{NFD}/old.txt"));
        let in_both = put(tmp.path(), &format!("{NFC}/both.txt"));
        put(tmp.path(), &format!("{NFD}/both.txt"));
        assert_eq!(resolve(tmp.path(), &format!("/{NFC}/old.txt")), only_nfd);
        assert_eq!(resolve(tmp.path(), &format!("/{NFC}/both.txt")), in_both);
        let key = format!("/{NFC}/both.txt");
        assert!(!is_row_file(tmp.path(), &tmp.path().join(NFD).join("both.txt"), &key));
        assert!(is_row_file(tmp.path(), &only_nfd, &format!("/{NFC}/old.txt")));
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_parent_is_an_error() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let locked = tmp.path().join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        // Root ignores permission bits; nothing to observe then.
        if std::fs::read_dir(&locked).is_err() {
            assert!(resolve_local_path(tmp.path(), &format!("/locked/{NFC}.txt")).is_err());
        }
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    // Works as root too: the OS rejects a NUL byte with a non-NotFound error.
    #[test]
    fn a_failing_stat_is_an_error_not_a_missing_file() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(resolve_local_path(tmp.path(), &format!("/{NFC}\0")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn another_spelling_is_not_followed_out_of_the_root() {
        let tmp = tempfile::tempdir().unwrap();
        let (root, outside) = (tmp.path().join("root"), tmp.path().join("outside"));
        std::fs::create_dir_all(&root).unwrap();
        put(&outside, "a.txt");
        std::os::unix::fs::symlink(&outside, root.join(NFD)).unwrap();
        assert!(resolve_local_path(&root, &format!("/{NFC}/a.txt")).is_err());
    }

    #[test]
    fn a_file_with_its_own_row_is_not_given_to_the_nfc_row() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("root");
        let file = put(&base, &format!("{NFD}.txt"));
        let db = LocalDb::open(tmp.path().join("db.sqlite")).unwrap();
        let (nfc, nfd) = (format!("/{NFC}.txt"), format!("/{NFD}.txt"));

        assert_eq!(row_key(&db, "r", &base, &file).unwrap(), nfc);
        assert_eq!(resolve_row_path(&db, "r", &base, &nfc).unwrap(), file);

        db.upsert_file("r", &nfd, 1, 1, b"h", SyncStatus::Synced, None).unwrap();
        assert_eq!(row_key(&db, "r", &base, &file).unwrap(), nfd);
        assert_eq!(resolve_row_path(&db, "r", &base, &nfc).unwrap(), base.join(&nfc[1..]));
        assert_eq!(resolve_row_path(&db, "r", &base, &nfd).unwrap(), file);
    }

    #[test]
    fn an_nfd_server_path_must_not_take_over_the_nfc_rows_file() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("root");
        put(&base, &format!("{NFD}.txt"));
        let db = LocalDb::open(tmp.path().join("db.sqlite")).unwrap();
        let (nfc, nfd) = (format!("/{NFC}.txt"), format!("/{NFD}.txt"));

        assert!(!takes_over_nfc_file(&db, "r", &base, &nfd).unwrap(), "no NFC row yet");
        db.upsert_file("r", &nfc, 1, 1, b"h", SyncStatus::Synced, None).unwrap();
        assert!(takes_over_nfc_file(&db, "r", &base, &nfd).unwrap());
        assert!(!takes_over_nfc_file(&db, "r", &base, &nfc).unwrap());
        put(&base, &format!("{NFC}.txt"));
        assert!(!takes_over_nfc_file(&db, "r", &base, &nfd).unwrap(), "each has its own file");
    }

    #[test]
    fn a_normalisation_rename_leaves_a_surviving_spelling() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("root");
        let old = put(&base, &format!("{NFD}.txt"));
        let new = base.join(format!("{NFC}.txt"));
        std::fs::rename(&old, &new).unwrap();
        let db = LocalDb::open(tmp.path().join("db.sqlite")).unwrap();
        let rel = format!("/{NFC}.txt");

        assert_eq!(surviving_spelling(&db, "r", &base, &rel, &old).unwrap(), Some(new.clone()));
        std::fs::rename(&new, &old).unwrap();
        assert_eq!(surviving_spelling(&db, "r", &base, &rel, &new).unwrap(), Some(old.clone()));
        std::fs::remove_file(&old).unwrap();
        assert_eq!(surviving_spelling(&db, "r", &base, &rel, &old).unwrap(), None);
    }

    #[test]
    fn case_collision_sees_through_an_nfd_name() {
        let tmp = tempfile::tempdir().unwrap();
        put(tmp.path(), &format!("{NFD}/{NFD}.txt"));
        let upper = format!("/{NFC}/CAF\u{00C9}.txt");
        assert_eq!(
            check_server_path_on(tmp.path(), &upper, true, true),
            Some(PathIssue::CaseCollision),
        );
        assert_eq!(check_server_path_on(tmp.path(), &format!("/{NFC}/{NFC}.txt"), true, true), None);
    }

    #[test]
    fn short_valid_path_has_no_issue() {
        let base = Path::new("C:/Sync");
        assert!(check_server_path(base, "/notes.txt", false).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn a_junction_counts_as_a_link() {
        let tmp = crate::test_support::temp_dir();
        let base = tmp.path().join("root");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&base).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(base.join("j"))
            .arg(&outside)
            .status()
            .unwrap();
        assert!(made.success());

        assert_eq!(link_below(&base, &base.join("j/x")).unwrap(), Some(base.join("j")));
    }
}
