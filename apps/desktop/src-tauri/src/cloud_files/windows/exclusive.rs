//! One handle no one else gets past, for what must be true of the very file
//! that is acted on: marking it in sync lets Windows drop its bytes at any
//! time, and dehydrating drops them at once.

use std::ffi::c_void;
use std::fs::File;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::Path;

use anyhow::{Context, Result};

use windows::core::{HRESULT, PCWSTR};
use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, HANDLE};
use windows::Win32::Storage::CloudFilters::{
    CfConvertToPlaceholder, CfDehydratePlaceholder, CfSetInSyncState, CfSetPinState,
    CF_CONVERT_FLAG_MARK_IN_SYNC, CF_DEHYDRATE_FLAG_NONE, CF_IN_SYNC_STATE_IN_SYNC,
    CF_PIN_STATE_UNPINNED, CF_SET_IN_SYNC_FLAG_NONE, CF_SET_PIN_FLAG_NONE,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES, FILE_READ_DATA,
    FILE_SHARE_MODE, FILE_WRITE_DATA, OPEN_EXISTING, WRITE_DAC,
};

use super::to_hstring;

/// The file open with no sharing: while this lives, nobody else can open it for
/// reading, writing, deleting or renaming, and no folder above it can be
/// renamed. Opening fails while another program has it open.
pub struct Exclusive(File);

impl Exclusive {
    pub fn open(path: &Path) -> Result<Self> {
        let path_w = to_hstring(path)?;
        // Data access is what the share mode is checked against; a handle
        // asking for attributes or `WRITE_DAC` alone would keep nobody out.
        let open = |access: u32| unsafe {
            CreateFileW(
                PCWSTR(path_w.as_ptr()),
                access,
                FILE_SHARE_MODE(0),
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                None,
            )
        };
        let access = (FILE_READ_DATA | FILE_READ_ATTRIBUTES).0 | WRITE_DAC.0;
        let handle = match open(access | FILE_WRITE_DATA.0) {
            // A read-only file.
            Err(e) if e.code() == HRESULT::from_win32(ERROR_ACCESS_DENIED.0) => open(access),
            other => other,
        }
        .context("open the file exclusively")?;
        // SAFETY: a handle just opened and owned by nothing else.
        Ok(Self(unsafe { File::from_raw_handle(handle.0) }))
    }

    fn handle(&self) -> HANDLE {
        HANDLE(self.0.as_raw_handle())
    }

    pub fn identity(&self) -> std::io::Result<Vec<u8>> {
        crate::identity::of_handle(self.handle())
    }

    pub fn metadata(&self) -> std::io::Result<std::fs::Metadata> {
        self.0.metadata()
    }

    /// Whether this is a placeholder marked in sync: then nothing has been
    /// written to it since.
    pub fn in_sync(&self) -> bool {
        super::status::in_sync_of(self.handle()) == Some(true)
    }

    /// The content, read from the start through this very handle.
    pub fn reader(&self) -> std::io::Result<&File> {
        use std::io::Seek;
        (&self.0).rewind()?;
        Ok(&self.0)
    }

    /// Mark the placeholder in sync; a plain file becomes one, storing `server_path`.
    pub fn mark_in_sync(&self, server_path: &str) -> Result<()> {
        let identity = server_path.as_bytes();
        let converted = unsafe {
            CfConvertToPlaceholder(
                self.handle(),
                Some(identity.as_ptr() as *const c_void),
                identity.len() as u32,
                CF_CONVERT_FLAG_MARK_IN_SYNC,
                None,
                None,
            )
        };
        if converted.is_ok() {
            return Ok(());
        }
        // Refused for one that is a placeholder already.
        unsafe {
            CfSetInSyncState(self.handle(), CF_IN_SYNC_STATE_IN_SYNC, CF_SET_IN_SYNC_FLAG_NONE, None)
                .context("CfSetInSyncState(IN_SYNC)")
        }
    }

    /// Unpin, mark in sync and drop the bytes.
    pub fn free(&self, server_path: &str) -> Result<()> {
        unsafe {
            CfSetPinState(self.handle(), CF_PIN_STATE_UNPINNED, CF_SET_PIN_FLAG_NONE, None)
                .context("CfSetPinState(UNPINNED)")?;
        }
        self.mark_in_sync(server_path)?;
        unsafe {
            CfDehydratePlaceholder(self.handle(), 0, -1, CF_DEHYDRATE_FLAG_NONE, None)
                .context("CfDehydratePlaceholder")
        }
    }
}
