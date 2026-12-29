pub mod sid;

use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use brewer_process::{EngineStatus, LogEntry, ProcessStatus, StartConfig, TelemetrySnapshot};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const PIPE_NAME: &str = r"\\.\pipe\systems.skyfall.brewer-e.daemon.v1";
pub const SERVICE_NAME: &str = "BrewerEDaemon";
pub const SERVICE_DISPLAY_NAME: &str = "BREWER-E Network Service";
const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum DaemonRequest {
    Ping,
    Status,
    Start {
        config: Box<StartConfig>,
    },
    Stop,
    Logs,
    Telemetry,
    SwitchSelector {
        selector: String,
        outbound_tag: String,
    },
    CompileRuleSet {
        source: PathBuf,
        output: PathBuf,
    },
    DisarmKillSwitch,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DaemonResponse {
    Pong {
        version: String,
        elevated: bool,
    },
    Status {
        process: ProcessStatus,
        engines: EngineStatus,
    },
    Ok,
    Compiled {
        compiled: bool,
    },
    Logs {
        entries: Vec<LogEntry>,
    },
    Telemetry {
        snapshot: TelemetrySnapshot,
    },
    Error {
        message: String,
    },
}

pub async fn write_frame<W: AsyncWrite + Unpin, T: Serialize>(
    writer: &mut W,
    value: &T,
) -> Result<()> {
    let payload = serde_json::to_vec(value).context("Не удалось сериализовать IPC-сообщение")?;
    ensure!(
        payload.len() <= MAX_FRAME_BYTES,
        "IPC-сообщение превышает допустимый размер"
    );
    let len = (payload.len() as u32).to_le_bytes();
    writer.write_all(&len).await?;
    writer.write_all(&payload).await?;
    writer.flush().await?;
    Ok(())
}

pub async fn read_frame<R: AsyncRead + Unpin, T: for<'de> Deserialize<'de>>(
    reader: &mut R,
) -> Result<T> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf).await?;
    let len = u32::from_le_bytes(len_buf) as usize;
    ensure!(
        len > 0 && len <= MAX_FRAME_BYTES,
        "Некорректный размер IPC-сообщения"
    );
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload).await?;
    serde_json::from_slice(&payload).context("Не удалось прочитать IPC-сообщение")
}

#[cfg(windows)]
pub async fn send_request(request: &DaemonRequest) -> Result<DaemonResponse> {
    use std::time::Duration;
    use tokio::net::windows::named_pipe::ClientOptions;

    let mut client = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match ClientOptions::new().open(PIPE_NAME) {
                Ok(client) => return Ok::<_, std::io::Error>(client),
                Err(error) if error.raw_os_error() == Some(231) => {
                    // ERROR_PIPE_BUSY: wait briefly for next server instance.
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                Err(error) => return Err(error),
            }
        }
    })
    .await
    .context("Истекло время подключения к службе BREWER-E")??;

    write_frame(&mut client, request).await?;
    read_frame(&mut client).await
}

#[cfg(not(windows))]
pub async fn send_request(_request: &DaemonRequest) -> Result<DaemonResponse> {
    anyhow::bail!("Служба BREWER-E поддерживается только в Windows")
}

#[cfg(windows)]
pub async fn is_daemon_available() -> bool {
    matches!(
        send_request(&DaemonRequest::Ping).await,
        Ok(DaemonResponse::Pong { .. })
    )
}

#[cfg(not(windows))]
pub async fn is_daemon_available() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn frame_roundtrip() {
        let req = DaemonRequest::SwitchSelector {
            selector: "default-select".into(),
            outbound_tag: "proxy-1-1".into(),
        };
        let mut buf = Vec::new();
        write_frame(&mut buf, &req).await.expect("write");
        let mut cursor = std::io::Cursor::new(buf);
        let decoded: DaemonRequest = read_frame(&mut cursor).await.expect("read");
        assert!(matches!(
            decoded,
            DaemonRequest::SwitchSelector {
                selector,
                outbound_tag
            } if selector == "default-select" && outbound_tag == "proxy-1-1"
        ));
    }
}
