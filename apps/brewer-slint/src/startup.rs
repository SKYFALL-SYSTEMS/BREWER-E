use std::path::PathBuf;

use anyhow::Result;

pub fn app_data_dir() -> Result<PathBuf> {
    let base = dirs::data_local_dir()
        .ok_or_else(|| anyhow::anyhow!("Не удалось определить каталог локальных данных"))?;
    Ok(base.join("systems.skyfall.brewer-e"))
}

pub fn starts_minimized() -> bool {
    std::env::args().skip(1).any(|arg| arg == "--minimized")
}

#[cfg(windows)]
mod win_instance {
    use std::{
        ffi::OsStr,
        os::windows::ffi::OsStrExt,
        ptr,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
    };
    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_OBJECT_0},
        System::Threading::{
            CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, SetEvent,
            WaitForSingleObject,
        },
    };

    const MUTEX_NAME: &str = "Local\\systems.skyfall.brewer-e.slint.v1";
    const WAKE_EVENT_NAME: &str = "Local\\systems.skyfall.brewer-e.slint.show.v1";

    fn wide(value: impl AsRef<OsStr>) -> Vec<u16> {
        value
            .as_ref()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    struct SharedHandle(usize);

    impl SharedHandle {
        fn raw(&self) -> HANDLE {
            self.0 as HANDLE
        }
    }

    impl Drop for SharedHandle {
        fn drop(&mut self) {
            if self.0 != 0 {
                unsafe { CloseHandle(self.raw()) };
            }
        }
    }

    pub struct SingleInstanceGuard {
        mutex: HANDLE,
        wake_event: Option<Arc<SharedHandle>>,
        closing: Arc<AtomicBool>,
    }

    impl SingleInstanceGuard {
        /// Spawns a tiny OS thread that wakes the hidden tray window whenever a second
        /// `BREWER-E.exe` launch occurs.
        pub fn spawn_wakeup_listener(&self, on_wake: impl Fn() + Send + 'static) {
            let Some(event) = self.wake_event.clone() else {
                return;
            };
            let closing = Arc::clone(&self.closing);
            let _ = std::thread::Builder::new()
                .name("brewer-wakeup".into())
                .spawn(move || {
                    while !closing.load(Ordering::Acquire) {
                        let wait = unsafe { WaitForSingleObject(event.raw(), INFINITE) };
                        if closing.load(Ordering::Acquire) {
                            break;
                        }
                        if wait == WAIT_OBJECT_0 {
                            on_wake();
                        } else {
                            break;
                        }
                    }
                });
        }
    }

    impl Drop for SingleInstanceGuard {
        fn drop(&mut self) {
            self.closing.store(true, Ordering::Release);
            if let Some(event) = &self.wake_event {
                unsafe { SetEvent(event.raw()) };
            }
            if !self.mutex.is_null() {
                unsafe { CloseHandle(self.mutex) };
            }
        }
    }

    fn signal_existing_instance() {
        let name = wide(WAKE_EVENT_NAME);
        let handle = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr()) };
        if !handle.is_null() {
            unsafe {
                SetEvent(handle);
                CloseHandle(handle);
            }
        }
    }

    pub fn acquire_single_instance() -> Option<SingleInstanceGuard> {
        let name = wide(MUTEX_NAME);
        let handle = unsafe { CreateMutexW(ptr::null(), 1, name.as_ptr()) };
        if handle.is_null() {
            return None;
        }
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            unsafe { CloseHandle(handle) };
            // Ask the already-running instance (even if hidden in tray) to show its window.
            signal_existing_instance();
            return None;
        }
        let event_name = wide(WAKE_EVENT_NAME);
        let event = unsafe { CreateEventW(ptr::null(), 0, 0, event_name.as_ptr()) };
        let wake_event = (!event.is_null()).then(|| Arc::new(SharedHandle(event as usize)));
        Some(SingleInstanceGuard {
            mutex: handle,
            wake_event,
            closing: Arc::new(AtomicBool::new(false)),
        })
    }
}

#[cfg(windows)]
pub use win_instance::acquire_single_instance;

#[cfg(not(windows))]
pub struct SingleInstanceGuard;

#[cfg(not(windows))]
impl SingleInstanceGuard {
    pub fn spawn_wakeup_listener(&self, _on_wake: impl Fn() + Send + 'static) {}
}

#[cfg(not(windows))]
pub fn acquire_single_instance() -> Option<SingleInstanceGuard> {
    Some(SingleInstanceGuard)
}

#[cfg(windows)]
pub fn request_elevation() -> Result<()> {
    use std::{ffi::OsStr, io, os::windows::ffi::OsStrExt};
    use windows_sys::Win32::{
        Foundation::ERROR_CANCELLED,
        UI::{
            Shell::{SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW},
            WindowsAndMessaging::SW_SHOWNORMAL,
        },
    };

    fn wide(value: impl AsRef<OsStr>) -> Vec<u16> {
        value
            .as_ref()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    let exe = std::env::current_exe()?;
    let path = wide(exe.as_os_str());
    let verb = wide("runas");
    let mut exec = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: verb.as_ptr(),
        lpFile: path.as_ptr(),
        nShow: SW_SHOWNORMAL,
        ..SHELLEXECUTEINFOW::default()
    };
    if unsafe { ShellExecuteExW(&mut exec) } != 0 {
        return Ok(());
    }
    let err = io::Error::last_os_error();
    if err.raw_os_error() == Some(ERROR_CANCELLED as i32) {
        anyhow::bail!("Запуск с правами администратора отменён.");
    }
    anyhow::bail!("Не удалось запустить BREWER-E от имени администратора: {err}");
}

#[cfg(not(windows))]
pub fn request_elevation() -> Result<()> {
    anyhow::bail!("Доступно только в Windows")
}
