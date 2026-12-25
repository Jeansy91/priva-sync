use std::io;
use std::path::{Path, PathBuf};

use windows::core::{HRESULT, HSTRING, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_INVALID_PARAMETER, HANDLE,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, GetFileInformationByHandleEx, GetFinalPathNameByHandleW, OpenFileById,
    ExtendedFileIdType, FileIdInfo, FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_128,
    FILE_ID_DESCRIPTOR, FILE_ID_DESCRIPTOR_0, FILE_ID_INFO, FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    OPEN_EXISTING,
};

/// Reads `FILE_ID_INFO` for `path`: a 64-bit volume serial plus a 128-bit
/// file id. Unlike the legacy `nFileIndexHigh/Low` pair, this doesn't
/// truncate ReFS's wider ids into a collision-prone 64 bits (current MS
/// guidance — see ADR-0063 for the comparison).
///
/// `FILE_FLAG_BACKUP_SEMANTICS` is required to open a directory handle at
/// all, so this works for both files and directories, mirroring the
/// existing `cloud_files::windows::with_handle` pattern.
pub(super) fn read(path: &Path) -> io::Result<Vec<u8>> {
    let path_str = path.to_str().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "non-UTF-8 path")
    })?;
    let path_w = HSTRING::from(path_str);

    let handle = unsafe {
        CreateFileW(
            PCWSTR(path_w.as_ptr()),
            FILE_READ_ATTRIBUTES.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            None,
        )
    }
    .map_err(win_err_to_io)?;

    let identity = of_handle(handle);
    unsafe {
        let _ = CloseHandle(handle);
    }
    identity
}

pub(super) fn of_handle(handle: HANDLE) -> io::Result<Vec<u8>> {
    let mut info = FILE_ID_INFO::default();
    unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileIdInfo,
            &mut info as *mut _ as *mut std::ffi::c_void,
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
    }
    .map_err(win_err_to_io)?;

    let mut bytes = Vec::with_capacity(24);
    bytes.extend_from_slice(&info.VolumeSerialNumber.to_le_bytes());
    bytes.extend_from_slice(&info.FileId.Identifier);
    Ok(bytes)
}

/// `OpenFileById` + `GetFinalPathNameByHandleW`; see [`super::locate`].
pub(super) fn locate(near: &Path, identity: &[u8]) -> io::Result<Option<PathBuf>> {
    if identity.len() != 24 || read(near)?[..8] != identity[..8] {
        return Err(io::Error::other("identity belongs to another volume"));
    }
    let mut id = [0u8; 16];
    id.copy_from_slice(&identity[8..]);
    let descriptor = FILE_ID_DESCRIPTOR {
        dwSize: std::mem::size_of::<FILE_ID_DESCRIPTOR>() as u32,
        Type: ExtendedFileIdType,
        Anonymous: FILE_ID_DESCRIPTOR_0 { ExtendedFileId: FILE_ID_128 { Identifier: id } },
    };

    let volume = open(near)?;
    let opened = unsafe {
        OpenFileById(
            volume,
            &descriptor,
            FILE_READ_ATTRIBUTES.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            FILE_FLAG_BACKUP_SEMANTICS,
        )
    };
    let result = match opened {
        Ok(handle) => {
            let found = final_path(handle);
            unsafe { let _ = CloseHandle(handle); }
            found.and_then(|found| Ok(Some(rebase(found, &final_path(volume)?, near))))
        }
        // NTFS answers "invalid parameter" for an id that no longer exists.
        Err(e) if e.code() == HRESULT::from_win32(ERROR_INVALID_PARAMETER.0)
            || e.code() == HRESULT::from_win32(ERROR_FILE_NOT_FOUND.0) => Ok(None),
        Err(e) => Err(win_err_to_io(e)),
    };
    unsafe { let _ = CloseHandle(volume); }
    result
}

fn open(path: &Path) -> io::Result<HANDLE> {
    let path_str = path.to_str().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "non-UTF-8 path")
    })?;
    let path_w = HSTRING::from(path_str);
    unsafe {
        CreateFileW(
            PCWSTR(path_w.as_ptr()),
            FILE_READ_ATTRIBUTES.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            None,
        )
    }
    .map_err(win_err_to_io)
}

fn final_path(handle: HANDLE) -> io::Result<PathBuf> {
    let mut buf = vec![0u16; 32_768];
    let len = unsafe { GetFinalPathNameByHandleW(handle, &mut buf, FILE_NAME_NORMALIZED) } as usize;
    if len == 0 || len >= buf.len() {
        return Err(io::Error::last_os_error());
    }
    Ok(PathBuf::from(String::from_utf16_lossy(&buf[..len])))
}

/// Spell `found` under `near` when it lies below `near_final`, so callers can
/// strip their own spelling of the root; otherwise drop the verbatim prefix.
fn rebase(found: PathBuf, near_final: &Path, near: &Path) -> PathBuf {
    let found = found.to_string_lossy().into_owned();
    let prefix = near_final.to_string_lossy().trim_end_matches('\\').to_string() + "\\";
    match found.get(..prefix.len()) {
        Some(head) if head.to_lowercase() == prefix.to_lowercase() => near.join(&found[prefix.len()..]),
        _ => PathBuf::from(found.strip_prefix(r"\\?\").unwrap_or(&found)),
    }
}

fn win_err_to_io(e: windows::core::Error) -> io::Error {
    io::Error::other(e)
}
