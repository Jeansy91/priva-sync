//! Windows "Long Paths" (paths beyond MAX_PATH) detection and opt-in.
//!
//! The exe carries a `longPathAware` manifest entry, but Windows additionally
//! requires the machine-wide `LongPathsEnabled` registry value. `enabled()`
//! reads it live; `enable()` sets it through an elevated `reg.exe` (UAC).

use serde::Serialize;

#[derive(Serialize, Clone, Debug)]
pub struct LongPathsStatus {
    /// `true` on platforms where the setting exists (Windows).
    pub supported: bool,
    /// `true` when paths beyond MAX_PATH work (always `true` off Windows).
    pub enabled: bool,
}

#[derive(Serialize, Clone, Debug)]
pub struct EnableOutcome {
    /// The user dismissed the UAC prompt.
    pub cancelled: bool,
    pub status: LongPathsStatus,
}

pub fn status() -> LongPathsStatus {
    LongPathsStatus { supported: cfg!(windows), enabled: enabled() }
}

#[cfg(windows)]
pub fn enabled() -> bool {
    use windows::core::w;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD};

    let mut data = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let rc = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("SYSTEM\\CurrentControlSet\\Control\\FileSystem"),
            w!("LongPathsEnabled"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut data as *mut u32 as *mut core::ffi::c_void),
            Some(&mut size),
        )
    };
    rc.is_ok() && data != 0
}

#[cfg(not(windows))]
pub fn enabled() -> bool {
    true
}

#[cfg(windows)]
pub fn enable() -> Result<EnableOutcome, String> {
    use windows::core::{w, HSTRING, PCWSTR};
    use windows::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, WAIT_OBJECT_0};
    use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
    use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
    use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

    if enabled() {
        return Ok(EnableOutcome { cancelled: false, status: status() });
    }

    // Absolute path to reg.exe in the system directory (no search-path lookup).
    let mut buf = [0u16; 260];
    let n = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    if n == 0 || n >= buf.len() {
        return Err("could not resolve the Windows system directory".into());
    }
    let reg_exe = format!("{}\\reg.exe", String::from_utf16_lossy(&buf[..n]));
    let file = HSTRING::from(reg_exe);
    let params = HSTRING::from(
        "add \"HKLM\\SYSTEM\\CurrentControlSet\\Control\\FileSystem\" /v LongPathsEnabled /t REG_DWORD /d 1 /f",
    );

    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };

    if let Err(e) = unsafe { ShellExecuteExW(&mut info) } {
        // The error carries the HRESULT of the last error; a later Win32 call
        // could already have overwritten GetLastError.
        if e.code() == ERROR_CANCELLED.to_hresult() {
            return Ok(EnableOutcome { cancelled: true, status: status() });
        }
        return Err(format!("could not start elevated reg.exe: {e}"));
    }
    if info.hProcess.is_invalid() {
        return Err("elevated reg.exe did not return a process handle".into());
    }

    let wait = unsafe { WaitForSingleObject(info.hProcess, INFINITE) };
    let mut code = 0u32;
    let got = unsafe { GetExitCodeProcess(info.hProcess, &mut code) };
    unsafe { let _ = CloseHandle(info.hProcess); }
    if wait != WAIT_OBJECT_0 {
        return Err("waiting for reg.exe failed".into());
    }
    got.map_err(|e| format!("could not read reg.exe exit code: {e}"))?;
    if code != 0 {
        return Err(format!("reg.exe failed with exit code {code}"));
    }

    let st = status();
    if !st.enabled {
        return Err("LongPathsEnabled is still not set after running reg.exe".into());
    }
    Ok(EnableOutcome { cancelled: false, status: st })
}

#[cfg(not(windows))]
pub fn enable() -> Result<EnableOutcome, String> {
    Ok(EnableOutcome { cancelled: false, status: status() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_supported_matches_platform() {
        assert_eq!(status().supported, cfg!(windows));
    }

    #[test]
    fn enabled_does_not_panic_and_is_true_off_windows() {
        let e = enabled();
        if !cfg!(windows) {
            assert!(e);
        }
    }
}
