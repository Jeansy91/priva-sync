//! File identity — the OS-assigned id that survives a rename (ADR-0063).
//!
//! `notify` only pairs a rename's `From`/`To` events on Linux (inotify);
//! on Windows and macOS they arrive as two unrelated events. This module
//! reads a stable-across-rename identity (NTFS/ReFS file id on Windows,
//! inode+device elsewhere) so the sync engine can join a disappeared path
//! against a newly staged one instead of guessing from timing.

use std::io;
use std::path::Path;

#[cfg(windows)]
mod windows;

#[cfg(unix)]
mod unix;

/// Reads `path`'s current file identity. Works for both files and
/// directories. Two paths carry the same identity, on the same volume, iff
/// they are (or were, before a rename) the same filesystem entry.
///
/// Not a guarantee on its own — identities can be reused by the filesystem
/// after deletion — so callers must confirm a match by other means (size,
/// content hash) before treating it as proof of a move.
pub fn read(path: &Path) -> io::Result<Vec<u8>> {
    #[cfg(windows)]
    {
        windows::read(path)
    }
    #[cfg(unix)]
    {
        unix::read(path)
    }
}

/// [`read`] for an open handle.
#[cfg(windows)]
pub fn of_handle(handle: ::windows::Win32::Foundation::HANDLE) -> io::Result<Vec<u8>> {
    windows::of_handle(handle)
}

/// Where the entry with `identity` is now, asked through `near`, any directory
/// of the same volume: `Ok(None)` when it no longer exists. A path inside
/// `near` is returned as a child of `near` as spelled by the caller.
#[cfg(windows)]
pub fn locate(near: &Path, identity: &[u8]) -> io::Result<Option<std::path::PathBuf>> {
    windows::locate(near, identity)
}

#[cfg(all(test, windows))]
mod windows_tests {
    #[test]
    fn an_entry_is_located_by_identity_after_a_rename_and_gone_after_removal() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        let old = dir.path().join("a.txt");
        std::fs::write(&old, b"x").unwrap();
        let id = super::read(&old).unwrap();

        let new = dir.path().join("sub").join("B.txt");
        std::fs::rename(&old, &new).unwrap();
        assert_eq!(super::locate(dir.path(), &id).unwrap(), Some(new.clone()));
        assert_eq!(
            super::locate(&dir.path().join("sub"), &id).unwrap(),
            Some(new.clone()),
        );

        std::fs::remove_file(&new).unwrap();
        assert_eq!(super::locate(dir.path(), &id).unwrap(), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn identity_survives_rename_on_same_volume() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("a.txt");
        fs::write(&original, b"hello").unwrap();

        let before = read(&original).unwrap();

        let renamed = dir.path().join("b.txt");
        fs::rename(&original, &renamed).unwrap();
        let after = read(&renamed).unwrap();

        assert_eq!(before, after);
    }

    #[test]
    fn different_files_have_different_identity() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.txt");
        let b = dir.path().join("b.txt");
        fs::write(&a, b"hello").unwrap();
        fs::write(&b, b"hello").unwrap();

        assert_ne!(read(&a).unwrap(), read(&b).unwrap());
    }
}
