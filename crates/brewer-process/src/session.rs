use std::{
    fmt,
    future::pending,
    io,
    net::{Ipv4Addr, SocketAddrV4, TcpListener},
    path::Path,
    process::{ExitStatus, Stdio},
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde_json::Value;
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWriteExt, BufReader},
    net::TcpStream,
    process::{Child, Command},
    sync::watch,
    task::JoinHandle,
    time::{sleep, timeout},
};

use crate::{
    Journal, StartConfig,
    provision::{Engine, Provisioner, SING_BOX, XRAY},
};

const START_TIMEOUT: Duration = Duration::from_secs(15);
const CHECK_TIMEOUT: Duration = Duration::from_secs(20);
const STOP_TIMEOUT: Duration = Duration::from_secs(5);
const PORT_RETRY: Duration = Duration::from_millis(50);
const LOG_LINE_LIMIT: usize = 2048;

#[derive(Debug)]
pub struct LocalPortUnavailable {
    pub port: u16,
    source: io::Error,
}

impl fmt::Display for LocalPortUnavailable {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "Локальный порт {} недоступен", self.port)
    }
}

impl std::error::Error for LocalPortUnavailable {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

pub(crate) struct Session {
    sing_box: EngineProcess,
    xray: Option<EngineProcess>,
}

impl Session {
    pub async fn start(
        provision: &Provisioner,
        journal: &Journal,
        config: StartConfig,
    ) -> Result<Self> {
        let xray_ports = match config.xray.as_ref() {
            Some(config) => bridge_ports(config)?,
            None => Vec::new(),
        };
        let sing_box = provision.ensure(SING_BOX).await?;
        let xray = match config.xray.as_ref() {
            Some(_) => Some(provision.ensure(XRAY).await?),
            None => None,
        };
        let sing_config = serde_json::to_vec(&config.sing_box)?;
        let xray_config = config.xray.as_ref().map(serde_json::to_vec).transpose()?;

        if let (Some(executable), Some(settings)) = (&xray, &xray_config) {
            check(XRAY, executable, settings, journal).await?;
        }
        check(SING_BOX, &sing_box, &sing_config, journal).await?;

        let reserved = reserve_ports(&config.ready_ports)?;
        drop(reserve_ports(&xray_ports)?);
        let mut xray = if let (Some(executable), Some(settings)) = (&xray, &xray_config) {
            let mut process = EngineProcess::spawn(XRAY, executable, journal, false, None)?;
            if let Err(err) = process.send_config(settings).await {
                let _ = process.stop().await;
                return Err(err);
            }
            if let Err(err) = process.wait_ready(&xray_ports, journal).await {
                let _ = process.stop().await;
                return Err(err);
            }
            Some(process)
        } else {
            None
        };

        drop(reserved);
        let mut sing_box = match EngineProcess::spawn(
            SING_BOX,
            &sing_box,
            journal,
            false,
            Some("sing-box started"),
        ) {
            Ok(process) => process,
            Err(err) => {
                if let Some(x) = xray.as_mut() {
                    let _ = x.stop().await;
                }
                return Err(err);
            }
        };
        if let Err(err) = sing_box.send_config(&sing_config).await {
            let _ = sing_box.stop().await;
            if let Some(x) = xray.as_mut() {
                let _ = x.stop().await;
            }
            return Err(err);
        }
        let mut session = Self { sing_box, xray };
        tokio::select! {
            result = session.sing_box.wait_ready(&config.ready_ports, journal) => {
                if let Err(err) = result {
                    let _ = session.stop().await;
                    return Err(err);
                }
            }
            status = wait_engine(session.xray.as_mut()) => {
                let _ = session.stop().await;
                let detail = journal.last_error_for(XRAY.name).unwrap_or_default();
                if detail.is_empty() {
                    bail!("Xray завершился во время запуска sing-box ({status}).");
                }
                bail!("Xray завершился во время запуска sing-box ({status}): {detail}");
            }
        }
        Ok(session)
    }

    pub fn has_xray(&self) -> bool {
        self.xray.is_some()
    }

    pub async fn wait_for_exit(&mut self) -> String {
        tokio::select! {
            status = self.sing_box.wait() => format!("sing-box завершился ({status})."),
            status = wait_engine(self.xray.as_mut()) => format!("Xray завершился ({status})."),
        }
    }

    pub async fn stop(&mut self) -> Result<()> {
        let sing = self.sing_box.stop().await;
        let xray = match self.xray.as_mut() {
            Some(process) => process.stop().await,
            None => Ok(()),
        };
        sing.and(xray)
    }
}

fn reserve_ports(ports: &[u16]) -> Result<Vec<TcpListener>> {
    ports
        .iter()
        .map(|port| {
            ensure!(*port != 0, "Порт подключения не задан.");
            let address = SocketAddrV4::new(Ipv4Addr::LOCALHOST, *port);
            TcpListener::bind(address).map_err(|source| {
                LocalPortUnavailable {
                    port: *port,
                    source,
                }
                .into()
            })
        })
        .collect()
}

fn bridge_ports(config: &Value) -> Result<Vec<u16>> {
    let inbounds = config["inbounds"]
        .as_array()
        .context("Мосты Xray не заданы")?;
    ensure!(!inbounds.is_empty(), "Мосты Xray не заданы.");
    inbounds
        .iter()
        .map(|inbound| {
            ensure!(
                inbound["listen"].as_str() == Some("127.0.0.1"),
                "Мост Xray должен использовать локальный адрес IPv4."
            );
            inbound["port"]
                .as_u64()
                .and_then(|port| u16::try_from(port).ok())
                .context("Порт моста Xray не задан")
        })
        .collect()
}

async fn wait_engine(process: Option<&mut EngineProcess>) -> String {
    match process {
        Some(process) => process.wait().await,
        None => pending().await,
    }
}

async fn check(
    engine: Engine,
    executable: &Path,
    settings: &[u8],
    journal: &Journal,
) -> Result<()> {
    let mut process = EngineProcess::spawn(engine, executable, journal, true, None)?;
    let status = timeout(CHECK_TIMEOUT, async {
        let sent = process.send_config(settings).await;
        let status = process.child.wait().await?;
        process.drain_logs().await;
        if status.success() {
            sent?;
        }
        Ok::<ExitStatus, anyhow::Error>(status)
    })
    .await
    .with_context(|| format!("Истекло время проверки конфигурации {}", engine.name))??;
    if !status.success() {
        let detail = journal.last_error_for(engine.name);
        match detail {
            Some(msg) => bail!("{} отклонил конфигурацию ({status}): {msg}", engine.name),
            None => bail!("{} отклонил конфигурацию ({status}). Проверьте журнал.", engine.name),
        }
    }
    Ok(())
}

struct EngineProcess {
    engine: Engine,
    child: Child,
    readers: [Option<JoinHandle<()>>; 2],
    ready: Option<watch::Receiver<bool>>,
    #[cfg(windows)]
    _job: std::os::windows::io::OwnedHandle,
}

impl EngineProcess {
    fn spawn(
        engine: Engine,
        executable: &Path,
        journal: &Journal,
        checking: bool,
        marker: Option<&'static str>,
    ) -> Result<Self> {
        let mut command = Command::new(executable);
        let directory = executable.parent().context("Некорректный путь к ядру")?;
        let args = if checking {
            engine.check_args
        } else {
            engine.run_args
        };
        command
            .current_dir(directory)
            .args(args)
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if engine.name == XRAY.name {
            command.env("XRAY_LOCATION_ASSET", directory);
        }

        #[cfg(windows)]
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);

        let mut child = command
            .spawn()
            .with_context(|| format!("Не удалось запустить {}", engine.name))?;
        #[cfg(windows)]
        let job = crate::windows_job::contain(&child)
            .with_context(|| format!("Не удалось зарегистрировать процесс {}", engine.name))?;
        let (signal, ready) = watch::channel(false);
        let readers = [
            child
                .stdout
                .take()
                .map(|pipe| listen(pipe, engine.name, journal.clone(), marker, signal.clone())),
            child
                .stderr
                .take()
                .map(|pipe| listen(pipe, engine.name, journal.clone(), marker, signal)),
        ];

        Ok(Self {
            engine,
            child,
            readers,
            ready: marker.map(|_| ready),
            #[cfg(windows)]
            _job: job,
        })
    }

    async fn send_config(&mut self, settings: &[u8]) -> Result<()> {
        let mut stdin = self
            .child
            .stdin
            .take()
            .context("Поток настроек ядра закрыт")?;
        timeout(START_TIMEOUT, stdin.write_all(settings))
            .await
            .with_context(|| format!("Истекло время передачи настроек {}", self.engine.name))?
            .with_context(|| format!("Не удалось передать настройки {}", self.engine.name))?;
        Ok(())
    }

    async fn wait_ready(&mut self, ports: &[u16], journal: &Journal) -> Result<()> {
        let ready = async {
            if let Some(signal) = self.ready.as_mut() {
                signal.wait_for(|ready| *ready).await?;
            }
            for port in ports {
                let address = SocketAddrV4::new(Ipv4Addr::LOCALHOST, *port);
                while TcpStream::connect(address).await.is_err() {
                    sleep(PORT_RETRY).await;
                }
            }
            Ok::<(), anyhow::Error>(())
        };

        tokio::select! {
            biased;
            exit = self.child.wait() => {
                self.drain_logs().await;
                let status = exit?;
                if let Some(detail) = journal.last_error_for(self.engine.name) {
                    bail!("{} завершился во время запуска ({status}): {detail}", self.engine.name);
                }
                bail!("{} завершился во время запуска ({status}). Проверьте журнал.", self.engine.name);
            }
            result = timeout(START_TIMEOUT, ready) => {
                result.with_context(|| format!("{} не подтвердил запуск", self.engine.name))??;
            }
        }
        if let Some(exit) = self.child.try_wait()? {
            if let Some(detail) = journal.last_error_for(self.engine.name) {
                bail!("{} завершился во время запуска ({exit}): {detail}", self.engine.name);
            }
            bail!("{} завершился во время запуска ({exit}).", self.engine.name);
        }
        Ok(())
    }

    async fn wait(&mut self) -> String {
        match self.child.wait().await {
            Ok(status) => status.to_string(),
            Err(error) => error.to_string(),
        }
    }

    async fn stop(&mut self) -> Result<()> {
        if self.child.try_wait()?.is_none() {
            timeout(STOP_TIMEOUT, self.child.kill())
                .await
                .map_err(|_| anyhow!("{} не остановился вовремя.", self.engine.name))??;
        }
        Ok(())
    }

    async fn drain_logs(&mut self) {
        for reader in self.readers.iter_mut().flatten() {
            let _ = timeout(Duration::from_millis(100), reader).await;
        }
    }
}

impl Drop for EngineProcess {
    fn drop(&mut self) {
        for reader in self.readers.iter().flatten() {
            reader.abort();
        }
    }
}

fn listen(
    pipe: impl AsyncRead + Unpin + Send + 'static,
    engine: &'static str,
    journal: Journal,
    marker: Option<&'static str>,
    signal: watch::Sender<bool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut reader = BufReader::new(pipe);
        let mut line = Vec::new();
        while let Ok(chunk) = reader.fill_buf().await {
            if chunk.is_empty() {
                break;
            }
            let end = chunk.iter().position(|byte| *byte == b'\n');
            let count = end.map_or(chunk.len(), |index| index + 1);
            let retained = count.min(LOG_LINE_LIMIT - line.len());
            line.extend_from_slice(&chunk[..retained]);
            reader.consume(count);
            if end.is_some() {
                record_line(&line, &journal, engine, marker, &signal);
                line.clear();
            }
        }
        if !line.is_empty() {
            record_line(&line, &journal, engine, marker, &signal);
        }
    })
}

fn record_line(
    bytes: &[u8],
    journal: &Journal,
    engine: &'static str,
    marker: Option<&'static str>,
    signal: &watch::Sender<bool>,
) {
    let line = String::from_utf8_lossy(bytes);
    let message = line.trim();
    if message.is_empty() {
        return;
    }

    let ready = marker.is_some_and(|marker| message.contains(marker));
    if ready {
        signal.send_replace(true);
    }

    let level = message
        .split_whitespace()
        .take(8)
        .find_map(|token| {
            let keyword = token.trim_matches(|character: char| !character.is_ascii_alphabetic());
            match keyword {
                "FATAL" | "ERROR" | "Error" | "Failed" => Some("error"),
                "WARN" | "Warning" | "WARNINGS" => Some("warn"),
                "INFO" | "Info" | "DEBUG" | "Debug" | "TRACE" => Some("info"),
                _ => None,
            }
        })
        .unwrap_or("info");

    // Keep the connection journal quiet at info level under sustained traffic.
    if ready || level != "info" {
        journal.record(engine, level, message);
    }
}
