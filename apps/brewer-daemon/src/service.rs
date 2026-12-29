use std::{
    ffi::{OsStr, c_void},
    io,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr,
    sync::OnceLock,
};

use anyhow::{Context, Result};
use brewer_ipc::{SERVICE_DISPLAY_NAME, SERVICE_NAME};
use tokio::sync::watch;
use windows_sys::Win32::System::Services::{
    ChangeServiceConfigW, CloseServiceHandle, ControlService, CreateServiceW, DeleteService,
    OpenSCManagerW, OpenServiceW, QueryServiceStatus, RegisterServiceCtrlHandlerExW, SC_HANDLE,
    SC_MANAGER_ALL_ACCESS, SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP, SERVICE_ALL_ACCESS,
    SERVICE_AUTO_START, SERVICE_CONTROL_INTERROGATE, SERVICE_CONTROL_SHUTDOWN,
    SERVICE_CONTROL_STOP, SERVICE_ERROR_NORMAL, SERVICE_RUNNING, SERVICE_START_PENDING,
    SERVICE_STATUS, SERVICE_STATUS_HANDLE, SERVICE_STOP_PENDING, SERVICE_STOPPED,
    SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS, SetServiceStatus, StartServiceCtrlDispatcherW,
    StartServiceW,
};

struct ServiceConfig {
    data_dir: PathBuf,
    owner_sid: Option<String>,
    shutdown_tx: watch::Sender<bool>,
}

static SERVICE_CTX: OnceLock<ServiceConfig> = OnceLock::new();
static STATUS_HANDLE: OnceLock<isize> = OnceLock::new();

struct ScHandle(SC_HANDLE);
impl Drop for ScHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CloseServiceHandle(self.0) };
        }
    }
}

fn wide(value: impl AsRef<OsStr>) -> Vec<u16> {
    value
        .as_ref()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

pub fn install(data_dir: &Path, owner_sid: Option<&str>) -> Result<()> {
    let exe = std::env::current_exe().context("Не удалось определить путь к brewer-daemon.exe")?;
    let mut cmd = format!(
        "\"{}\" --service --data-dir \"{}\"",
        exe.display(),
        data_dir.display()
    );
    if let Some(sid) = owner_sid.filter(|s| brewer_ipc::sid::is_safe_sid(s)) {
        cmd.push_str(&format!(" --owner-sid {sid}"));
    }

    let scm = unsafe { OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_ALL_ACCESS) };
    if scm.is_null() {
        return Err(io::Error::last_os_error())
            .context("Не удалось открыть Service Control Manager (нужны права администратора)");
    }
    let scm = ScHandle(scm);

    let name_w = wide(SERVICE_NAME);
    let display_w = wide(SERVICE_DISPLAY_NAME);
    let cmd_w = wide(&cmd);

    let existing = unsafe { OpenServiceW(scm.0, name_w.as_ptr(), SERVICE_ALL_ACCESS) };
    let svc = if !existing.is_null() {
        let svc = ScHandle(existing);
        stop_and_wait(&svc)?;
        let ok = unsafe {
            ChangeServiceConfigW(
                svc.0,
                SERVICE_WIN32_OWN_PROCESS,
                SERVICE_AUTO_START,
                SERVICE_ERROR_NORMAL,
                cmd_w.as_ptr(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                display_w.as_ptr(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error()).context("Не удалось обновить службу BREWER-E");
        }
        svc
    } else {
        let created = unsafe {
            CreateServiceW(
                scm.0,
                name_w.as_ptr(),
                display_w.as_ptr(),
                SERVICE_ALL_ACCESS,
                SERVICE_WIN32_OWN_PROCESS,
                SERVICE_AUTO_START,
                SERVICE_ERROR_NORMAL,
                cmd_w.as_ptr(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
            )
        };
        if created.is_null() {
            return Err(io::Error::last_os_error())
                .context("Не удалось зарегистрировать службу BREWER-E");
        }
        ScHandle(created)
    };

    if unsafe { StartServiceW(svc.0, 0, ptr::null()) } == 0 {
        return Err(io::Error::last_os_error()).context("Не удалось запустить службу BREWER-E");
    }
    Ok(())
}

fn stop_and_wait(svc: &ScHandle) -> Result<()> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(12);
    let mut sent = false;
    loop {
        let mut status = SERVICE_STATUS::default();
        if unsafe { QueryServiceStatus(svc.0, &mut status) } == 0 {
            return Err(io::Error::last_os_error())
                .context("Не удалось проверить состояние службы");
        }
        match status.dwCurrentState {
            SERVICE_STOPPED => return Ok(()),
            SERVICE_STOP_PENDING | SERVICE_START_PENDING => (),
            _ if !sent => {
                if unsafe { ControlService(svc.0, SERVICE_CONTROL_STOP, &mut status) } == 0 {
                    return Err(io::Error::last_os_error())
                        .context("Не удалось остановить службу BREWER-E");
                }
                sent = true;
            }
            _ => (),
        }
        anyhow::ensure!(
            std::time::Instant::now() < deadline,
            "Служба BREWER-E не остановилась вовремя"
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

pub fn uninstall() -> Result<()> {
    let scm = unsafe { OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_ALL_ACCESS) };
    if scm.is_null() {
        return Err(io::Error::last_os_error())
            .context("Не удалось открыть Service Control Manager (нужны права администратора)");
    }
    let scm = ScHandle(scm);
    let name_w = wide(SERVICE_NAME);
    let svc = unsafe { OpenServiceW(scm.0, name_w.as_ptr(), SERVICE_ALL_ACCESS) };
    if svc.is_null() {
        return Ok(());
    }
    let svc = ScHandle(svc);

    stop_and_wait(&svc)?;
    if unsafe { DeleteService(svc.0) } == 0 {
        return Err(io::Error::last_os_error()).context("Не удалось удалить службу BREWER-E");
    }
    Ok(())
}

pub fn run_service(data_dir: PathBuf, owner_sid: Option<String>) -> Result<()> {
    let (shutdown_tx, _) = watch::channel(false);
    let _ = SERVICE_CTX.set(ServiceConfig {
        data_dir,
        owner_sid,
        shutdown_tx,
    });
    let mut name_w = wide(SERVICE_NAME);
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: name_w.as_mut_ptr(),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW {
            lpServiceName: ptr::null_mut(),
            lpServiceProc: None,
        },
    ];
    if unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } == 0 {
        return Err(io::Error::last_os_error()).context("StartServiceCtrlDispatcherW failed");
    }
    Ok(())
}

unsafe extern "system" fn service_main(_argc: u32, _argv: *mut *mut u16) {
    let name_w = wide(SERVICE_NAME);
    let handle = unsafe {
        RegisterServiceCtrlHandlerExW(name_w.as_ptr(), Some(control_handler), ptr::null())
    };
    if handle.is_null() {
        return;
    }
    let _ = STATUS_HANDLE.set(handle as isize);
    report_status(handle, SERVICE_START_PENDING, 0);

    let Some(ctx) = SERVICE_CTX.get() else {
        report_status(handle, SERVICE_STOPPED, 1);
        return;
    };
    let shutdown_rx = ctx.shutdown_tx.subscribe();
    report_status(handle, SERVICE_RUNNING, 0);

    let exit_code =
        match crate::run_server(ctx.data_dir.clone(), ctx.owner_sid.clone(), shutdown_rx) {
            Ok(()) => 0,
            Err(_) => 1,
        };
    report_status(handle, SERVICE_STOPPED, exit_code);
}

unsafe extern "system" fn control_handler(
    control: u32,
    _event_type: u32,
    _event_data: *mut c_void,
    _context: *mut c_void,
) -> u32 {
    match control {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            if let Some(&raw) = STATUS_HANDLE.get() {
                report_status(raw as SERVICE_STATUS_HANDLE, SERVICE_STOP_PENDING, 0);
            }
            if let Some(ctx) = SERVICE_CTX.get() {
                let _ = ctx.shutdown_tx.send(true);
            }
            0
        }
        SERVICE_CONTROL_INTERROGATE => 0,
        _ => 120, // ERROR_CALL_NOT_IMPLEMENTED
    }
}

fn report_status(handle: SERVICE_STATUS_HANDLE, state: u32, exit_code: u32) {
    let accepted = if state == SERVICE_RUNNING {
        SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN
    } else {
        0
    };
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: accepted,
        dwWin32ExitCode: exit_code,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: if state == SERVICE_START_PENDING || state == SERVICE_STOP_PENDING {
            5000
        } else {
            0
        },
    };
    unsafe { SetServiceStatus(handle, &status) };
}
