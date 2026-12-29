use anyhow::Result;

#[cfg(windows)]
pub fn current_user_sid() -> Result<String> {
    windows::process_sid(unsafe { windows_sys::Win32::System::Threading::GetCurrentProcess() })
}

#[cfg(not(windows))]
pub fn current_user_sid() -> Result<String> {
    Ok(String::new())
}

#[cfg(windows)]
pub fn verify_pipe_client_sid(pipe_handle: std::os::windows::io::RawHandle, expected_sid: Option<&str>) -> Result<()> {
    windows::verify_pipe_client_sid(pipe_handle, expected_sid)
}

#[cfg(windows)]
pub fn pipe_sddl(owner_sid: Option<&str>) -> String {
    match owner_sid.filter(|s| is_safe_sid(s)) {
        Some(sid) => format!("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;{sid})"),
        None => "D:(A;;GA;;;SY)(A;;GA;;;BA)".to_owned(),
    }
}

pub fn is_safe_sid(sid: &str) -> bool {
    sid.starts_with("S-1-")
        && sid.len() <= 128
        && sid
            .bytes()
            .all(|b| b.is_ascii_digit() || b == b'S' || b == b'-')
}

#[cfg(windows)]
mod windows {
    use std::{
        ffi::c_void,
        io,
        os::windows::io::{FromRawHandle, OwnedHandle, RawHandle},
        ptr,
    };

    use anyhow::{Context, Result, bail};
    use windows_sys::Win32::{
        Foundation::{HANDLE, LocalFree},
        Security::{
            Authorization::ConvertSidToStringSidW, GetTokenInformation, TOKEN_QUERY, TOKEN_USER,
            TokenUser,
        },
        System::{
            Pipes::GetNamedPipeClientProcessId,
            Threading::{OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION},
        },
    };

    pub(super) fn process_sid(process: HANDLE) -> Result<String> {
        let mut token: HANDLE = ptr::null_mut();
        if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
            return Err(io::Error::last_os_error()).context("OpenProcessToken failed");
        }
        let _token = unsafe { OwnedHandle::from_raw_handle(token.cast()) };

        let mut needed = 0u32;
        unsafe {
            GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut needed);
        }
        if needed == 0 {
            return Err(io::Error::last_os_error()).context("GetTokenInformation size failed");
        }
        let mut buffer = vec![0u8; needed as usize];
        if unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                needed,
                &mut needed,
            )
        } == 0
        {
            return Err(io::Error::last_os_error()).context("GetTokenInformation(TokenUser) failed");
        }
        let user = unsafe { &*(buffer.as_ptr() as *const TOKEN_USER) };
        let mut wide_sid: *mut u16 = ptr::null_mut();
        if unsafe { ConvertSidToStringSidW(user.User.Sid, &mut wide_sid) } == 0
            || wide_sid.is_null()
        {
            return Err(io::Error::last_os_error()).context("ConvertSidToStringSidW failed");
        }
        struct LocalMem(*mut c_void);
        impl Drop for LocalMem {
            fn drop(&mut self) {
                unsafe { LocalFree(self.0) };
            }
        }
        let _mem = LocalMem(wide_sid.cast());
        let mut len = 0usize;
        unsafe {
            while *wide_sid.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(wide_sid, len);
            Ok(String::from_utf16_lossy(slice))
        }
    }

    pub(super) fn verify_pipe_client_sid(
        pipe_handle: RawHandle,
        expected_sid: Option<&str>,
    ) -> Result<()> {
        let mut pid = 0u32;
        if unsafe { GetNamedPipeClientProcessId(pipe_handle.cast(), &mut pid) } == 0 {
            return Err(io::Error::last_os_error()).context("GetNamedPipeClientProcessId failed");
        }
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            return Err(io::Error::last_os_error()).context("OpenProcess(client) failed");
        }
        let _process = unsafe { OwnedHandle::from_raw_handle(process.cast()) };
        let caller_sid = process_sid(process)?;
        if let Some(expected) = expected_sid {
            if caller_sid == expected || caller_sid == "S-1-5-18" {
                return Ok(());
            }
            bail!("Неавторизованный клиент IPC (SID не совпадает)");
        }
        Ok(())
    }
}
