use anyhow::Result;

/// RAII guard that enables Windows per-user system HTTP/HTTPS proxy and restores
/// the previous Internet Settings values when dropped.
pub struct SystemProxyGuard {
    #[cfg(windows)]
    previous: Option<windows::PreviousProxy>,
}

impl SystemProxyGuard {
    pub fn enable(port: u16) -> Result<Self> {
        #[cfg(windows)]
        {
            let previous = windows::enable(port)?;
            Ok(Self {
                previous: Some(previous),
            })
        }
        #[cfg(not(windows))]
        {
            let _ = port;
            Ok(Self {})
        }
    }

    pub fn restore(&mut self) {
        #[cfg(windows)]
        if let Some(prev) = self.previous.take() {
            let _ = windows::restore(&prev);
        }
    }
}

impl Drop for SystemProxyGuard {
    fn drop(&mut self) {
        self.restore();
    }
}

#[cfg(windows)]
mod windows {
    use std::{ffi::OsStr, io, os::windows::ffi::OsStrExt, ptr};

    use anyhow::{Context, Result};
    use windows_sys::Win32::{
        Networking::WinInet::{
            INTERNET_OPTION_REFRESH, INTERNET_OPTION_SETTINGS_CHANGED, InternetSetOptionW,
        },
        System::Registry::{
            HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_DWORD, REG_SZ, RegCloseKey,
            RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
        },
    };

    const SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings";
    const BYPASS: &str = "localhost;127.*;10.*;192.168.*;172.16.*;172.31.*;<local>";

    pub(super) struct PreviousProxy {
        enable: Option<u32>,
        server: Option<String>,
        override_list: Option<String>,
    }

    struct RegKey(HKEY);
    impl Drop for RegKey {
        fn drop(&mut self) {
            unsafe { RegCloseKey(self.0) };
        }
    }

    fn wide(value: impl AsRef<OsStr>) -> Vec<u16> {
        value
            .as_ref()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn open_key(access: u32) -> Result<RegKey> {
        let subkey = wide(SUBKEY);
        let mut hkey: HKEY = ptr::null_mut();
        let status = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, access, &mut hkey) };
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32))
                .context("Не удалось открыть настройки системного прокси Windows");
        }
        Ok(RegKey(hkey))
    }

    fn query_dword(key: HKEY, name: &str) -> Option<u32> {
        let name = wide(name);
        let mut kind = 0u32;
        let mut value = 0u32;
        let mut len = size_of::<u32>() as u32;
        let status = unsafe {
            RegQueryValueExW(
                key,
                name.as_ptr(),
                ptr::null_mut(),
                &mut kind,
                ptr::from_mut(&mut value).cast(),
                &mut len,
            )
        };
        (status == 0 && kind == REG_DWORD).then_some(value)
    }

    fn query_string(key: HKEY, name: &str) -> Option<String> {
        let name = wide(name);
        let mut kind = 0u32;
        let mut len = 0u32;
        let status = unsafe {
            RegQueryValueExW(
                key,
                name.as_ptr(),
                ptr::null_mut(),
                &mut kind,
                ptr::null_mut(),
                &mut len,
            )
        };
        if status != 0 || kind != REG_SZ || len < 2 {
            return None;
        }
        let mut buf = vec![0u16; (len as usize).div_ceil(2)];
        let status = unsafe {
            RegQueryValueExW(
                key,
                name.as_ptr(),
                ptr::null_mut(),
                &mut kind,
                buf.as_mut_ptr().cast(),
                &mut len,
            )
        };
        if status != 0 {
            return None;
        }
        let slice = buf.split(|&u| u == 0).next().unwrap_or_default();
        Some(String::from_utf16_lossy(slice))
    }

    fn set_dword(key: HKEY, name: &str, value: u32) -> Result<()> {
        let name = wide(name);
        let status = unsafe {
            RegSetValueExW(
                key,
                name.as_ptr(),
                0,
                REG_DWORD,
                ptr::from_ref(&value).cast(),
                size_of::<u32>() as u32,
            )
        };
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32))
                .context("Не удалось записать параметр системного прокси");
        }
        Ok(())
    }

    fn set_string(key: HKEY, name: &str, value: &str) -> Result<()> {
        let name = wide(name);
        let data = wide(value);
        let status = unsafe {
            RegSetValueExW(
                key,
                name.as_ptr(),
                0,
                REG_SZ,
                data.as_ptr().cast(),
                (data.len() * size_of::<u16>()) as u32,
            )
        };
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32))
                .context("Не удалось записать адрес системного прокси");
        }
        Ok(())
    }

    fn delete_value(key: HKEY, name: &str) {
        let name = wide(name);
        unsafe { RegDeleteValueW(key, name.as_ptr()) };
    }

    fn notify_wininet() {
        unsafe {
            InternetSetOptionW(ptr::null_mut(), INTERNET_OPTION_SETTINGS_CHANGED, ptr::null(), 0);
            InternetSetOptionW(ptr::null_mut(), INTERNET_OPTION_REFRESH, ptr::null(), 0);
        }
    }

    pub(super) fn enable(port: u16) -> Result<PreviousProxy> {
        let key = open_key(KEY_READ | KEY_WRITE)?;
        let previous = PreviousProxy {
            enable: query_dword(key.0, "ProxyEnable"),
            server: query_string(key.0, "ProxyServer"),
            override_list: query_string(key.0, "ProxyOverride"),
        };
        set_dword(key.0, "ProxyEnable", 1)?;
        set_string(key.0, "ProxyServer", &format!("127.0.0.1:{port}"))?;
        set_string(key.0, "ProxyOverride", BYPASS)?;
        notify_wininet();
        Ok(previous)
    }

    pub(super) fn restore(previous: &PreviousProxy) -> Result<()> {
        let key = open_key(KEY_WRITE)?;
        match previous.enable {
            Some(v) => set_dword(key.0, "ProxyEnable", v)?,
            None => set_dword(key.0, "ProxyEnable", 0)?,
        }
        match &previous.server {
            Some(v) => set_string(key.0, "ProxyServer", v)?,
            None => delete_value(key.0, "ProxyServer"),
        }
        match &previous.override_list {
            Some(v) => set_string(key.0, "ProxyOverride", v)?,
            None => delete_value(key.0, "ProxyOverride"),
        }
        notify_wininet();
        Ok(())
    }
}
