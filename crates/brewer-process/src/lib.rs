mod clash;
mod killswitch;
mod measure;
mod network;
mod provision;
mod session;
mod sysproxy;
#[cfg(windows)]
mod windows_job;

use std::{
    collections::{BTreeMap, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, Mutex as SyncMutex},
};

use anyhow::{Context, Result, anyhow, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::{
    sync::{Mutex, oneshot, watch},
    task::JoinHandle,
};

use clash::ClashClient;
use killswitch::KillSwitchGuard;
use provision::{Provisioner, SING_BOX, XRAY};
use session::Session;

pub use clash::{ConnectionRecord, TelemetrySnapshot, TrafficStats};
pub use measure::{MeasureOptions, ProfileTest};
pub use network::NetworkWatcher;
pub use session::LocalPortUnavailable;
pub use sysproxy::SystemProxyGuard;

const LOG_CAPACITY: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionMeta {
    pub proxy_port: u16,
    #[serde(default)]
    pub active_profile_ids: Vec<String>,
    #[serde(default)]
    pub selector_map: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClashControl {
    pub port: u16,
    pub secret: String,
    #[serde(default)]
    pub outbound_labels: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartConfig {
    pub sing_box: Value,
    pub xray: Option<Value>,
    pub ready_ports: Vec<u16>,
    #[serde(default)]
    pub clash_api: Option<ClashControl>,
    #[serde(default)]
    pub system_proxy_port: Option<u16>,
    #[serde(default)]
    pub kill_switch: bool,
    #[serde(default)]
    pub meta: Option<SessionMeta>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessStatus {
    pub running: bool,
    pub sing_box: bool,
    pub xray: bool,
    pub starting: bool,
    #[serde(default)]
    pub kill_switch_engaged: bool,
    #[serde(default)]
    pub meta: Option<SessionMeta>,
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineStatus {
    pub sing_box_installed: bool,
    pub xray_installed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEntry {
    pub engine: String,
    pub level: String,
    pub message: String,
}

#[derive(Clone, Default)]
struct Journal(Arc<SyncMutex<VecDeque<LogEntry>>>);

impl Journal {
    fn record(&self, engine: &'static str, level: &'static str, message: impl Into<String>) {
        let mut entries = self.0.lock().expect("journal lock poisoned");
        if entries.len() == LOG_CAPACITY {
            entries.pop_front();
        }
        entries.push_back(LogEntry {
            engine: engine.to_owned(),
            level: level.to_owned(),
            message: message.into(),
        });
    }

    fn snapshot(&self) -> Vec<LogEntry> {
        self.0
            .lock()
            .expect("journal lock poisoned")
            .iter()
            .cloned()
            .collect()
    }

    pub(crate) fn last_error_for(&self, engine: &str) -> Option<String> {
        let entries = self.0.lock().expect("journal lock poisoned");
        entries
            .iter()
            .rev()
            .find(|e| e.engine == engine && matches!(e.level.as_str(), "error" | "warn"))
            .map(|e| e.message.clone())
    }
}

struct ActiveSession {
    stop: Option<oneshot::Sender<()>>,
    task: JoinHandle<Result<()>>,
}

struct Inner {
    provision: Arc<Provisioner>,
    journal: Journal,
    status: watch::Sender<ProcessStatus>,
    session: Mutex<Option<ActiveSession>>,
    clash: SyncMutex<Option<Arc<ClashClient>>>,
    kill_switch: SyncMutex<Option<KillSwitchGuard>>,
}

#[derive(Clone)]
pub struct ProcessManager(Arc<Inner>);

impl ProcessManager {
    pub fn new(data_dir: PathBuf) -> Result<Self> {
        let root = std::path::absolute(data_dir)?.join("engines");
        let (status, _) = watch::channel(ProcessStatus::default());
        Ok(Self(Arc::new(Inner {
            provision: Arc::new(Provisioner::new(root)),
            journal: Journal::default(),
            status,
            session: Mutex::new(None),
            clash: SyncMutex::new(None),
            kill_switch: SyncMutex::new(None),
        })))
    }

    pub fn engines(&self) -> EngineStatus {
        EngineStatus {
            sing_box_installed: self.0.provision.installed(SING_BOX),
            xray_installed: self.0.provision.installed(XRAY),
        }
    }

    pub fn subscribe(&self) -> watch::Receiver<ProcessStatus> {
        self.0.status.subscribe()
    }

    pub async fn status(&self) -> ProcessStatus {
        self.0.status.borrow().clone()
    }

    pub fn logs(&self) -> Vec<LogEntry> {
        self.0.journal.snapshot()
    }

    pub async fn compile_rule_set(&self, source_json: &Path, output_srs: &Path) -> Result<bool> {
        self.0
            .provision
            .compile_rule_set(source_json, output_srs)
            .await
    }

    pub async fn telemetry(&self) -> Result<TelemetrySnapshot> {
        let client = self
            .0
            .clash
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let Some(client) = client else {
            return Ok(TelemetrySnapshot::default());
        };
        client.telemetry().await
    }

    pub async fn switch_selector(&self, selector: &str, outbound_tag: &str) -> Result<()> {
        let client = self
            .0
            .clash
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .context("Нет активного подключения с поддержкой переключения на лету")?;
        client.switch_selector(selector, outbound_tag).await
    }

    pub fn disarm_kill_switch(&self) {
        let mut ks = self
            .0
            .kill_switch
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if ks.take().is_some() {
            let mut next = self.0.status.borrow().clone();
            next.kill_switch_engaged = false;
            self.0.status.send_replace(next);
            self.0
                .journal
                .record("brewer", "info", "Kill-Switch отключён.");
        }
    }

    pub async fn start(&self, config: StartConfig) -> Result<()> {
        let mut active = self.0.session.lock().await;
        ensure!(
            active
                .as_ref()
                .is_none_or(|session| session.task.is_finished()),
            "Подключение уже запущено или запускается."
        );

        // Release any previous kill-switch block before starting a fresh session.
        self.disarm_kill_switch();

        let (stop, stop_request) = oneshot::channel();
        let (started, startup_result) = oneshot::channel();
        self.0.status.send_replace(ProcessStatus {
            starting: true,
            ..ProcessStatus::default()
        });
        let task = tokio::spawn(supervise(
            Arc::clone(&self.0),
            config,
            stop_request,
            started,
        ));
        *active = Some(ActiveSession {
            stop: Some(stop),
            task,
        });
        drop(active);

        startup_result
            .await
            .context("Остановка службы подключения")?
    }

    pub async fn stop(&self) -> Result<()> {
        let mut active = self.0.session.lock().await;
        let result = match active.as_mut() {
            Some(session) => {
                if let Some(stop) = session.stop.take() {
                    let _ = stop.send(());
                }
                (&mut session.task)
                    .await
                    .context("Ошибка остановки подключения")
                    .and_then(std::convert::identity)
            }
            None => Ok(()),
        };
        *active = None;
        self.disarm_kill_switch();
        if result.is_ok() {
            self.0.status.send_replace(ProcessStatus::default());
        }
        result
    }

    pub async fn test_profile_with_options(
        &self,
        config: StartConfig,
        socks_port: u16,
        options: measure::MeasureOptions,
    ) -> Result<ProfileTest> {
        measure::run_with_options(&self.0.provision, &self.0.journal, config, socks_port, options)
            .await
    }

    pub async fn test_profile(&self, config: StartConfig, socks_port: u16) -> Result<ProfileTest> {
        self.test_profile_with_options(config, socks_port, measure::MeasureOptions::default())
            .await
    }
}

async fn supervise(
    inner: Arc<Inner>,
    config: StartConfig,
    mut stop: oneshot::Receiver<()>,
    started: oneshot::Sender<Result<()>>,
) -> Result<()> {
    let clash_control = config.clash_api.clone();
    let system_proxy_port = config.system_proxy_port;
    let kill_switch_enabled = config.kill_switch;
    let meta = config.meta.clone();

    let startup = tokio::select! {
        biased;
        _ = &mut stop => None,
        outcome = Session::start(&inner.provision, &inner.journal, config) => Some(outcome),
    };
    let mut session = match startup {
        Some(Ok(session)) => session,
        Some(Err(error)) => {
            let message = format!("{error:#}");
            inner.journal.record("brewer", "error", message.clone());
            inner.status.send_replace(ProcessStatus {
                error: Some(message),
                ..ProcessStatus::default()
            });
            let _ = started.send(Err(error));
            return Ok(());
        }
        None => {
            inner.status.send_replace(ProcessStatus::default());
            let _ = started.send(Err(anyhow!("Запуск отменён.")));
            return Ok(());
        }
    };

    let mut sys_proxy = match system_proxy_port {
        Some(port) => match SystemProxyGuard::enable(port) {
            Ok(guard) => {
                inner.journal.record(
                    "brewer",
                    "info",
                    format!("Системный прокси Windows включён: 127.0.0.1:{port}"),
                );
                Some(guard)
            }
            Err(error) => {
                inner.journal.record(
                    "brewer",
                    "warn",
                    format!("Не удалось включить системный прокси: {error:#}"),
                );
                None
            }
        },
        None => None,
    };

    if let Some(ctrl) = clash_control
        && let Ok(client) = ClashClient::new(ctrl.port, ctrl.secret, ctrl.outbound_labels)
    {
        *inner.clash.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(client));
    }

    inner.status.send_replace(ProcessStatus {
        running: true,
        sing_box: true,
        xray: session.has_xray(),
        meta,
        ..ProcessStatus::default()
    });
    let _ = started.send(Ok(()));

    let exit = tokio::select! {
        biased;
        _ = &mut stop => None,
        reason = session.wait_for_exit() => Some(reason),
    };

    *inner.clash.lock().unwrap_or_else(|e| e.into_inner()) = None;
    if let Some(guard) = sys_proxy.as_mut() {
        guard.restore();
    }
    let stopped = session.stop().await;

    let mut kill_switch_engaged = false;
    if exit.is_some() && kill_switch_enabled {
        let mut allowed = Vec::new();
        if let Ok(exe) = std::env::current_exe() {
            allowed.push(exe);
        }
        if let Some(sb) = inner.provision.installed_path(SING_BOX) {
            allowed.push(sb);
        }
        if let Some(xr) = inner.provision.installed_path(XRAY) {
            allowed.push(xr);
        }
        let refs: Vec<&Path> = allowed.iter().map(PathBuf::as_path).collect();
        match KillSwitchGuard::engage(&refs) {
            Ok(guard) => {
                *inner.kill_switch.lock().unwrap_or_else(|e| e.into_inner()) = Some(guard);
                kill_switch_engaged = true;
                inner.journal.record(
                    "brewer",
                    "warn",
                    "Kill-Switch активирован: исходящий трафик заблокирован до переподключения или отключения.",
                );
            }
            Err(err) => {
                inner.journal.record(
                    "brewer",
                    "error",
                    format!("Не удалось активировать Kill-Switch: {err:#}"),
                );
            }
        }
    }

    let error = exit.or_else(|| stopped.as_ref().err().map(|error| format!("{error:#}")));
    if let Some(error) = error.as_ref() {
        inner.journal.record("brewer", "error", error.clone());
    }
    inner.status.send_replace(ProcessStatus {
        kill_switch_engaged,
        error,
        ..ProcessStatus::default()
    });
    stopped
}
