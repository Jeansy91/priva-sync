//! Status helpers that flip a placeholder's IN_SYNC flag so Explorer
//! shows the correct overlay icon, plus the dehydrated-check used by
//! the eager-hydration sweep.

use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;

use anyhow::{Context, Result};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::CloudFilters::{
    CfGetPlaceholderInfo, CF_PLACEHOLDER_BASIC_INFO, CF_PLACEHOLDER_INFO_BASIC,
    CfGetPlaceholderStateFromAttributeTag, CfSetInSyncState, CfSetPinState,
    CF_PLACEHOLDER_STATE_INVALID, CF_PLACEHOLDER_STATE_IN_SYNC, CF_PLACEHOLDER_STATE_PLACEHOLDER,
    CF_IN_SYNC_STATE_IN_SYNC, CF_IN_SYNC_STATE_NOT_IN_SYNC,
    CF_PIN_STATE_PINNED, CF_PIN_STATE_UNPINNED,
    CF_SET_IN_SYNC_FLAG_NONE, CF_SET_PIN_FLAG_NONE,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FindClose, FindFirstFileW, GetFileAttributesW, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, OPEN_EXISTING, WIN32_FIND_DATAW,
    FileBasicInfo, GetFileInformationByHandleEx, FILE_BASIC_INFO,
};

use super::{to_hstring, with_handle};

// CfSetInSyncState (not CfUpdatePlaceholder) is the canonical API for
// flipping the in-sync bit: it also works on the sync-root directory
// itself, where CfUpdatePlaceholder fails with
// ERROR_CLOUD_FILE_ACCESS_DENIED.

pub fn mark_in_sync(path: &Path) -> Result<()> {
    with_handle(path, |h| unsafe {
        CfSetInSyncState(h, CF_IN_SYNC_STATE_IN_SYNC, CF_SET_IN_SYNC_FLAG_NONE, None)
            .context("CfSetInSyncState(IN_SYNC)")
    })
}

pub fn mark_syncing(path: &Path) -> Result<()> {
    // Clear the in-sync bit so Explorer shows the sync-pending overlay.
    with_handle(path, |h| unsafe {
        CfSetInSyncState(h, CF_IN_SYNC_STATE_NOT_IN_SYNC, CF_SET_IN_SYNC_FLAG_NONE, None)
            .context("CfSetInSyncState(NOT_IN_SYNC)")
    })
}

/// Pin a placeholder so Windows never dehydrates it. Used for excluded files
///: they have no server copy, so a dehydrated excluded file could never
/// be recalled — pinning keeps the content permanently on disk.
pub fn set_pinned(path: &Path) -> Result<()> {
    with_handle(path, |h| unsafe {
        CfSetPinState(h, CF_PIN_STATE_PINNED, CF_SET_PIN_FLAG_NONE, None)
            .context("CfSetPinState(PINNED)")
    })
}

/// Unpin a placeholder so Windows is allowed to dehydrate it again — the
/// inverse of [`set_pinned`], used by the "free up space" context-menu verb.
pub fn set_unpinned(path: &Path) -> Result<()> {
    with_handle(path, |h| unsafe {
        CfSetPinState(h, CF_PIN_STATE_UNPINNED, CF_SET_PIN_FLAG_NONE, None)
            .context("CfSetPinState(UNPINNED)")
    })
}

/// Whether the file at `path` is a placeholder marked in sync, asked through
/// its directory entry: nothing opens the file. `false` when in doubt, also
/// when the process's placeholder compatibility mode hides the reparse data.
pub fn is_in_sync(path: &Path) -> bool {
    let Ok(path_w) = to_hstring(path) else { return false };
    let mut data = WIN32_FIND_DATAW::default();
    let Ok(find) = (unsafe { FindFirstFileW(PCWSTR(path_w.as_ptr()), &mut data) }) else { return false };
    let _ = unsafe { FindClose(find) };
    let state = unsafe { CfGetPlaceholderStateFromAttributeTag(data.dwFileAttributes, data.dwReserved0) };
    let wanted = CF_PLACEHOLDER_STATE_PLACEHOLDER.0 | CF_PLACEHOLDER_STATE_IN_SYNC.0;
    state != CF_PLACEHOLDER_STATE_INVALID && state.0 & wanted == wanted
}

/// NTFS's time of the last change to the file behind `handle`, in 100 ns. Every
/// write moves it, also one that puts the modification time back.
pub(super) fn change_time_of(handle: HANDLE) -> std::io::Result<i64> {
    let mut info = FILE_BASIC_INFO::default();
    // SAFETY: the buffer is the structure the class names.
    unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileBasicInfo,
            std::ptr::from_mut(&mut info).cast(),
            std::mem::size_of::<FILE_BASIC_INFO>() as u32,
        )
    }?;
    Ok(info.ChangeTime)
}

/// [`change_time_of`] for a path, keeping nobody out.
pub fn change_time(path: &Path) -> std::io::Result<i64> {
    let file = std::fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES.0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(path)?;
    change_time_of(HANDLE(file.as_raw_handle()))
}

/// Whether the placeholder behind `handle` is marked in sync; `None` when the
/// entry is no placeholder or cannot be asked. Windows takes the mark away when
/// a file is written to or renamed.
pub(super) fn in_sync_of(handle: HANDLE) -> Option<bool> {
    // The fixed part is followed by the stored identity, at most 4 KiB.
    let mut buffer = [0u64; (std::mem::size_of::<CF_PLACEHOLDER_BASIC_INFO>() + 4096) / 8 + 1];
    unsafe {
        CfGetPlaceholderInfo(
            handle,
            CF_PLACEHOLDER_INFO_BASIC,
            buffer.as_mut_ptr().cast(),
            std::mem::size_of_val(&buffer) as u32,
            None,
        )
    }
    .ok()?;
    // SAFETY: filled by the call above; the buffer is aligned for it.
    let info = unsafe { &*buffer.as_ptr().cast::<CF_PLACEHOLDER_BASIC_INFO>() };
    Some(info.InSyncState == CF_IN_SYNC_STATE_IN_SYNC)
}

/// Whether the file at `path` is a placeholder that has lost its in-sync mark:
/// a hint that it was written to. `false` when that cannot be told.
pub fn lost_in_sync(path: &Path) -> bool {
    if is_in_sync(path) {
        return false;
    }
    let Ok(path_w) = to_hstring(path) else { return false };
    let opened = unsafe {
        CreateFileW(
            PCWSTR(path_w.as_ptr()),
            FILE_READ_ATTRIBUTES.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            None,
        )
    };
    let Ok(handle) = opened else { return false };
    let state = in_sync_of(handle);
    unsafe { let _ = CloseHandle(handle); }
    state == Some(false)
}

pub fn is_dehydrated(path: &Path) -> bool {
    let Ok(path_w) = to_hstring(path) else { return false };
    let attrs = unsafe { GetFileAttributesW(PCWSTR(path_w.as_ptr())) };
    attrs != u32::MAX && (attrs & FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0) != 0
}
