//! Per-user pipe name shared by the daemon and the shell extension.
//!
//! This file is compiled into both crates (the daemon includes it via
//! `#[path]`), so both sides always derive the identical name.

const PIPE_PREFIX: &str = r"\\.\pipe\privasync-";

/// Pipe name for the user with the given SID string (e.g. `S-1-5-21-...`).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn pipe_name_for_sid(sid: &str) -> String {
    format!("{PIPE_PREFIX}{sid}")
}

/// The current user's SID string, or `None` if it cannot be determined.
#[cfg(windows)]
pub fn current_user_sid() -> Option<String> {
    use windows::core::PWSTR;
    use windows::Win32::Foundation::{CloseHandle, LocalFree, HANDLE, HLOCAL};
    use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;

        // First call only reports the required buffer size.
        let mut len: u32 = 0;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut len);
        if len == 0 {
            let _ = CloseHandle(token);
            return None;
        }
        // u64 backing keeps the buffer suitably aligned for TOKEN_USER.
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        let res = GetTokenInformation(
            token,
            TokenUser,
            Some(buf.as_mut_ptr() as *mut _),
            len,
            &mut len,
        );
        let _ = CloseHandle(token);
        res.ok()?;

        let token_user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut sid = PWSTR::null();
        ConvertSidToStringSidW(token_user.User.Sid, &mut sid).ok()?;
        let s = sid.to_string().ok();
        let _ = LocalFree(Some(HLOCAL(sid.0 as *mut _)));
        s
    }
}

/// Pipe name for the current user.
#[cfg(windows)]
pub fn current_pipe_name() -> Option<String> {
    current_user_sid().map(|sid| pipe_name_for_sid(&sid))
}

/// No per-user pipe off Windows.
#[cfg(not(windows))]
pub fn current_pipe_name() -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_is_derived_from_the_sid() {
        assert_eq!(
            pipe_name_for_sid("S-1-5-21-1-2-3-1001"),
            r"\\.\pipe\privasync-S-1-5-21-1-2-3-1001"
        );
        assert_ne!(pipe_name_for_sid("S-1-5-21-1"), pipe_name_for_sid("S-1-5-21-2"));
    }
}
