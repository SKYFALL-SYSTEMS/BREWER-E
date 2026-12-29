use std::{
    io::ErrorKind,
    net::{Ipv4Addr, TcpListener},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};

#[cfg(windows)]
pub fn is_elevated() -> bool {
    use std::{mem, ptr};

    use windows_sys::Win32::{
        Foundation::CloseHandle,
        Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation},
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };

    // Query the token of this process. The handle is closed on either result.
    unsafe {
        let mut token = ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut length = 0;
        let success = GetTokenInformation(
            token,
            TokenElevation,
            ptr::from_mut(&mut elevation).cast(),
            mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut length,
        );
        CloseHandle(token);
        success != 0 && elevation.TokenIsElevated != 0
    }
}

#[cfg(not(windows))]
pub fn is_elevated() -> bool {
    true
}

pub fn available_proxy_port(preferred: u16) -> Result<u16> {
    for port in preferred..=preferred.saturating_add(31) {
        match TcpListener::bind((Ipv4Addr::LOCALHOST, port)) {
            Ok(listener) => return Ok(listener.local_addr()?.port()),
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::AddrInUse | ErrorKind::PermissionDenied
                ) => {}
            Err(error) => return Err(error).context("Не удалось проверить порт локального прокси"),
        }
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .context("Не удалось выделить свободный порт локального прокси")?;
    Ok(listener.local_addr()?.port())
}

pub fn free_loopback_port(avoid: u16) -> Result<u16> {
    let mut guards = Vec::new();
    loop {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .context("Не удалось выделить порт локального API")?;
        let port = listener.local_addr()?.port();
        if port != avoid {
            return Ok(port);
        }
        guards.push(listener);
    }
}

pub fn daemon_executable_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let name = if cfg!(windows) {
        "brewer-daemon.exe"
    } else {
        "brewer-daemon"
    };
    let candidate = dir.join(name);
    candidate.is_file().then_some(candidate)
}

#[cfg(windows)]
pub fn set_autostart(enabled: bool) -> Result<()> {
    use std::{ffi::OsStr, io, os::windows::ffi::OsStrExt, ptr};
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_SZ, RegCloseKey, RegDeleteValueW, RegOpenKeyExW,
        RegSetValueExW,
    };

    fn wide(value: impl AsRef<OsStr>) -> Vec<u16> {
        value
            .as_ref()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    let subkey = wide(r"Software\Microsoft\Windows\CurrentVersion\Run");
    let value_name = wide("BREWER-E");
    let mut hkey: HKEY = ptr::null_mut();
    let status =
        unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_WRITE, &mut hkey) };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32))
            .context("Не удалось открыть ветку автозапуска Windows");
    }
    struct KeyGuard(HKEY);
    impl Drop for KeyGuard {
        fn drop(&mut self) {
            unsafe { RegCloseKey(self.0) };
        }
    }
    let _guard = KeyGuard(hkey);

    if enabled {
        let exe = std::env::current_exe().context("Не удалось определить путь к BREWER-E")?;
        let cmd = wide(format!("\"{}\" --minimized", exe.display()));
        let status = unsafe {
            RegSetValueExW(
                hkey,
                value_name.as_ptr(),
                0,
                REG_SZ,
                cmd.as_ptr().cast(),
                (cmd.len() * size_of::<u16>()) as u32,
            )
        };
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32))
                .context("Не удалось включить автозапуск Windows");
        }
    } else {
        let _ = unsafe { RegDeleteValueW(hkey, value_name.as_ptr()) };
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn set_autostart(_enabled: bool) -> Result<()> {
    Ok(())
}

#[cfg(windows)]
pub fn run_daemon_admin_action(args: &str) -> Result<()> {
    use std::{
        ffi::OsStr,
        io,
        os::windows::{
            ffi::OsStrExt,
            io::{FromRawHandle, OwnedHandle},
        },
    };
    use windows_sys::Win32::{
        Foundation::{ERROR_CANCELLED, WAIT_OBJECT_0},
        System::Threading::{GetExitCodeProcess, WaitForSingleObject},
        UI::{
            Shell::{
                SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
                ShellExecuteExW,
            },
            WindowsAndMessaging::SW_HIDE,
        },
    };

    fn wide(value: impl AsRef<OsStr>) -> Vec<u16> {
        value
            .as_ref()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    let daemon = daemon_executable_path()
        .context("Файл brewer-daemon.exe не найден рядом с BREWER-E")?;
    let path_w = wide(daemon.as_os_str());
    let verb_w = wide("runas");
    let params_w = wide(args);

    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI | SEE_MASK_NOCLOSEPROCESS,
        lpVerb: verb_w.as_ptr(),
        lpFile: path_w.as_ptr(),
        lpParameters: params_w.as_ptr(),
        nShow: SW_HIDE,
        ..SHELLEXECUTEINFOW::default()
    };
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(ERROR_CANCELLED as i32) {
            anyhow::bail!("Операция со службой отменена пользователем");
        }
        return Err(err).context("Не удалось запустить установщик службы BREWER-E");
    }
    if !info.hProcess.is_null() {
        let _proc = unsafe { OwnedHandle::from_raw_handle(info.hProcess.cast()) };
        if unsafe { WaitForSingleObject(info.hProcess, 45_000) } != WAIT_OBJECT_0 {
            anyhow::bail!("Не удалось дождаться установщика службы");
        } else {
            let mut exit_code = 0u32;
            if unsafe { GetExitCodeProcess(info.hProcess, &mut exit_code) } == 0 {
                return Err(std::io::Error::last_os_error()).context("Не удалось проверить результат установки");
            }
            if exit_code != 0 {
                anyhow::bail!("Установщик службы завершился с кодом {exit_code}");
            }
        }
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn run_daemon_admin_action(_args: &str) -> Result<()> {
    anyhow::bail!("Служба BREWER-E доступна только в Windows")
}

pub fn install_daemon_service(data_dir: &Path) -> Result<()> {
    let sid = brewer_ipc::sid::current_user_sid()?;
    let args = format!(
        "--install --owner-sid {} --data-dir \"{}\"",
        sid,
        data_dir.display()
    );
    run_daemon_admin_action(&args)
}

pub fn uninstall_daemon_service() -> Result<()> {
    run_daemon_admin_action("--uninstall")
}
