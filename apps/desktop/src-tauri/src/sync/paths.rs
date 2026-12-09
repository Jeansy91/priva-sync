//! Path validation + manipulation helpers shared across the sync engine.
//!
//! All functions are pure and self-contained — they receive paths/strings and
//! return decisions, no I/O against state. This keeps them trivially testable
//! and independent of `SyncEngine`.

use std::path::{Path, PathBuf};
use anyhow::Result;

use crate::db::SyncRootEntry;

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

/// Whether every component of `rel` (a canonical server path) exists in
/// `base` with exactly this spelling. On a case-insensitive filesystem
/// (Windows, macOS) `base/A` resolves to an existing `base/a`, so a path that
/// merely differs in case must not be treated as the same entry.
pub(super) fn exists_with_exact_case(base: &Path, rel: &str) -> bool {
    let mut dir = base.to_path_buf();
    for comp in rel.split('/').filter(|s| !s.is_empty()) {
        let Ok(entries) = std::fs::read_dir(&dir) else { return false };
        if !entries.filter_map(|e| e.ok()).any(|e| e.file_name().to_string_lossy() == comp) {
            return false;
        }
        dir.push(comp);
    }
    true
}

/// Whether the local filesystem treats names case-insensitively.
pub(super) const CASE_INSENSITIVE_FS: bool = cfg!(any(target_os = "windows", target_os = "macos"));

/// Removes a single *regular file* that has no DB row. Never recursive:
/// directories, symlinks and anything else are left alone, so a server
/// tombstone for an untracked path cannot delete a tree. On case-insensitive
/// filesystems the name must match on disk exactly. Returns `true` if a file
/// was removed.
pub(super) fn remove_untracked_file(base: &Path, rel: &str) -> bool {
    if canonicalize_server_path(rel).as_deref() != Some(rel) {
        return false;
    }
    if CASE_INSENSITIVE_FS && !exists_with_exact_case(base, rel) {
        return false;
    }
    let abs = base.join(rel.trim_start_matches('/'));
    match std::fs::symlink_metadata(&abs) {
        Ok(m) if m.file_type().is_file() => std::fs::remove_file(&abs).is_ok(),
        _ => false,
    }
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
    let lower = component.to_lowercase();
    entries
        .filter_map(|e| e.ok())
        .any(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            name.to_lowercase() == lower && name != component
        })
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
    for component in server_path.split('/').filter(|s| !s.is_empty()) {
        if case_collision(&dir, component) {
            return Some(PathIssue::CaseCollision);
        }
        dir.push(component);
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
    use unicode_normalization::UnicodeNormalization as _;
    let rel = path.strip_prefix(base)
        .map_err(|_| anyhow::anyhow!("path not under base"))?
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("non-UTF8 path"))?
        .replace('\\', "/");
    // NFC-normalise so macOS NFD filenames stored in the DB match NFC paths
    // received from other clients or the server.
    let normalised: String = rel.nfc().collect();
    Ok(format!("/{normalised}"))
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

    fn root(id: &str, local_path: &str) -> SyncRootEntry {
        SyncRootEntry {
            id:             id.to_string(),
            name:           "n".to_string(),
            local_path:     local_path.to_string(),
            server_root_id: "srv".to_string(),
            download_mode:  "on_demand".to_string(),
            read_only:      false,
            paused:         false,
            kind:           crate::db::ROOT_KIND_OWNED.to_string(),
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

    // Audit #2: a tombstone without DB row removes at most one plain file;
    // directories (the whole sync folder included) are never removed.
    #[test]
    fn untracked_tombstone_removes_at_most_a_single_regular_file() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        std::fs::create_dir_all(base.join("dir/sub")).unwrap();
        std::fs::write(base.join("dir/sub/keep.txt"), b"k").unwrap();
        std::fs::write(base.join("a"), b"a").unwrap();
        std::fs::write(base.join("file.txt"), b"f").unwrap();

        for p in ["/", "", "//", "//a", "/a/", "/dir", "/dir/sub", "/dir/", "/nope"] {
            assert!(!remove_untracked_file(base, p), "must not remove {p:?}");
        }
        assert!(base.join("a").exists(), "//a and /a/ must not reach /a as a different spelling");
        assert!(base.join("dir/sub/keep.txt").exists(), "directories must survive");
        assert!(base.exists());

        assert!(remove_untracked_file(base, "/file.txt"));
        assert!(!base.join("file.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn untracked_tombstone_does_not_follow_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("root");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&base).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("x"), b"x").unwrap();
        std::os::unix::fs::symlink(&outside, base.join("link")).unwrap();

        assert!(!remove_untracked_file(&base, "/link"));
        assert!(outside.join("x").exists());
    }

    // Audit #2: on case-insensitive filesystems `/A` resolves to `/a`; a
    // tombstone spelled differently must not match the existing entry.
    #[test]
    fn exact_case_check_distinguishes_spellings() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("a")).unwrap();
        std::fs::write(tmp.path().join("a/f.txt"), b"x").unwrap();
        assert!(exists_with_exact_case(tmp.path(), "/a/f.txt"));
        assert!(!exists_with_exact_case(tmp.path(), "/A/f.txt"));
        assert!(!exists_with_exact_case(tmp.path(), "/a/F.txt"));
        // The Windows gate refuses the differently-spelled tombstone outright.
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

    #[test]
    fn short_valid_path_has_no_issue() {
        let base = Path::new("C:/Sync");
        assert!(check_server_path(base, "/notes.txt", false).is_none());
    }
}
