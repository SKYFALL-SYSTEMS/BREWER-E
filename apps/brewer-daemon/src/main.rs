#[cfg(windows)]
mod service;

use std::{path::PathBuf, sync::Arc};

use anyhow::{Context, Result, bail};
use brewer_ipc::{DaemonRequest, DaemonResponse, PIPE_NAME, read_frame, write_frame};
use brewer_process::ProcessManager;
use tokio::sync::watch;

#[derive(Debug)]
struct Args {
    mode: Mode,
    owner_sid: Option<String>,
    data_dir: Option<PathBuf>,
}

#[derive(Debug, PartialEq, Eq)]
enum Mode {
    Service,
    Foreground,
    Install,
    Uninstall,
}

fn parse_args() -> Result<Args> {
    let mut mode = Mode::Foreground;
    let mut owner_sid = None;
    let mut data_dir = None;
    let mut iter = std::env::args().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--service" => mode = Mode::Service,
            "--foreground" => mode = Mode::Foreground,
            "--install" => mode = Mode::Install,
            "--uninstall" => mode = Mode::Uninstall,
            "--owner-sid" => {
                owner_sid = Some(iter.next().context("Ожидается значение для --owner-sid")?);
            }
            "--data-dir" => {
                data_dir = Some(PathBuf::from(
                    iter.next().context("Ожидается путь для --data-dir")?,
                ));
            }
            other => bail!("Неизвестный аргумент: {other}"),
        }
    }
    Ok(Args {
        mode,
        owner_sid,
        data_dir,
    })
}

fn main() {
    if let Err(error) = run() {
        eprintln!("brewer-daemon error: {error:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let args = parse_args()?;
    let data_dir = args.data_dir.unwrap_or_else(default_data_dir);
    match args.mode {
        Mode::Install => {
            #[cfg(windows)]
            {
                let sid = args.owner_sid.as_deref();
                service::install(&data_dir, sid)
            }
            #[cfg(not(windows))]
            {
                bail!("Установка службы доступна только в Windows")
            }
        }
        Mode::Uninstall => {
            #[cfg(windows)]
            {
                service::uninstall()
            }
            #[cfg(not(windows))]
            {
                bail!("Удаление службы доступно только в Windows")
            }
        }
        Mode::Service => {
            #[cfg(windows)]
            {
                service::run_service(data_dir, args.owner_sid)
            }
            #[cfg(not(windows))]
            {
                bail!("Режим службы доступен только в Windows")
            }
        }
        Mode::Foreground => {
            let (_tx, rx) = watch::channel(false);
            run_server(data_dir, args.owner_sid, rx)
        }
    }
}

fn default_data_dir() -> PathBuf {
    std::env::var_os("ProgramData")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("systems.skyfall.brewer-e")
}

pub(crate) fn run_server(
    data_dir: PathBuf,
    owner_sid: Option<String>,
    mut shutdown: watch::Receiver<bool>,
) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("brewer-daemon")
        .enable_all()
        .build()
        .context("Не удалось создать Tokio runtime для службы")?;

    runtime.block_on(async move {
        let processes = Arc::new(ProcessManager::new(data_dir)?);
        let result = serve_pipe(Arc::clone(&processes), owner_sid, &mut shutdown).await;
        let _ = processes.stop().await;
        result
    })
}

#[cfg(windows)]
async fn serve_pipe(
    processes: Arc<ProcessManager>,
    owner_sid: Option<String>,
    shutdown: &mut watch::Receiver<bool>,
) -> Result<()> {
    use std::os::windows::io::AsRawHandle;

    let sddl = brewer_ipc::sid::pipe_sddl(owner_sid.as_deref());
    let mut server = create_pipe_instance(&sddl, true)?;

    loop {
        tokio::select! {
            biased;
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
            connect = server.connect() => {
                connect.context("Ошибка подключения клиента к Named Pipe")?;
                let connected = server;
                server = create_pipe_instance(&sddl, false)?;

                let processes = Arc::clone(&processes);
                let expected_sid = owner_sid.clone();
                tokio::spawn(async move {
                    let raw = connected.as_raw_handle();
                    if let Err(err) = brewer_ipc::sid::verify_pipe_client_sid(raw, expected_sid.as_deref()) {
                        let mut pipe = connected;
                        let _ = write_frame(&mut pipe, &DaemonResponse::Error { message: format!("{err:#}") }).await;
                        return;
                    }
                    handle_client(connected, processes).await;
                });
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
fn create_pipe_instance(
    sddl: &str,
    first: bool,
) -> Result<tokio::net::windows::named_pipe::NamedPipeServer> {
    use std::{ffi::OsStr, io, os::windows::ffi::OsStrExt, ptr};
    use tokio::net::windows::named_pipe::ServerOptions;
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::{
            Authorization::{
                ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
            },
            PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
        },
    };

    let wide_sddl: Vec<u16> = OsStr::new(sddl)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide_sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            ptr::null_mut(),
        )
    };
    if ok == 0 || sd.is_null() {
        return Err(io::Error::last_os_error()).context("Не удалось создать Security Descriptor для Named Pipe");
    }
    struct SdGuard(PSECURITY_DESCRIPTOR);
    impl Drop for SdGuard {
        fn drop(&mut self) {
            unsafe { LocalFree(self.0) };
        }
    }
    let _guard = SdGuard(sd);

    let mut attrs = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd,
        bInheritHandle: 0,
    };
    let mut opts = ServerOptions::new();
    opts.first_pipe_instance(first);
    unsafe { opts.create_with_security_attributes_raw(PIPE_NAME, ptr::from_mut(&mut attrs).cast()) }
        .context("Не удалось создать Named Pipe службы BREWER-E")
}

#[cfg(not(windows))]
async fn serve_pipe(
    _processes: Arc<ProcessManager>,
    _owner_sid: Option<String>,
    _shutdown: &mut watch::Receiver<bool>,
) -> Result<()> {
    bail!("Named Pipe сервер поддерживается только в Windows")
}

async fn handle_client<S>(mut stream: S, processes: Arc<ProcessManager>)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    // An idle client must not hold an incomplete frame indefinitely.
    let deadline = std::time::Duration::from_secs(10);
    let request = match tokio::time::timeout(deadline, read_frame::<_, DaemonRequest>(&mut stream)).await {
        Ok(Ok(req)) => req,
        _ => return,
    };
    let response = dispatch(request, &processes).await;
    let _ = tokio::time::timeout(deadline, write_frame(&mut stream, &response)).await;
}

async fn dispatch(request: DaemonRequest, processes: &ProcessManager) -> DaemonResponse {
    match request {
        DaemonRequest::Ping => DaemonResponse::Pong {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            elevated: true,
        },
        DaemonRequest::Status => DaemonResponse::Status {
            process: processes.status().await,
            engines: processes.engines(),
        },
        DaemonRequest::Start { config } => match processes.start(*config).await {
            Ok(()) => DaemonResponse::Ok,
            Err(err) => DaemonResponse::Error {
                message: format!("{err:#}"),
            },
        },
        DaemonRequest::Stop => match processes.stop().await {
            Ok(()) => DaemonResponse::Ok,
            Err(err) => DaemonResponse::Error {
                message: format!("{err:#}"),
            },
        },
        DaemonRequest::Logs => DaemonResponse::Logs {
            entries: processes.logs(),
        },
        DaemonRequest::Telemetry => match processes.telemetry().await {
            Ok(snapshot) => DaemonResponse::Telemetry { snapshot },
            Err(err) => DaemonResponse::Error {
                message: format!("{err:#}"),
            },
        },
        DaemonRequest::SwitchSelector {
            selector,
            outbound_tag,
        } => match processes.switch_selector(&selector, &outbound_tag).await {
            Ok(()) => DaemonResponse::Ok,
            Err(err) => DaemonResponse::Error {
                message: format!("{err:#}"),
            },
        },
        DaemonRequest::CompileRuleSet { source, output } => {
            match processes.compile_rule_set(&source, &output).await {
                Ok(compiled) => DaemonResponse::Compiled { compiled },
                Err(err) => DaemonResponse::Error {
                    message: format!("{err:#}"),
                },
            }
        }
        DaemonRequest::DisarmKillSwitch => {
            processes.disarm_kill_switch();
            DaemonResponse::Ok
        }
    }
}
