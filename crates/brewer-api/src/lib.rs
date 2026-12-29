mod domain_lists;
mod platform;
mod profile_tests;
mod profiles;
mod tun;

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use brewer_core::{
    ClashApiConfig, ConnectionMode, DEFAULT_SELECTOR, PlanOptions, RouteRule, RouteTarget,
    active_profile_ids, routed_connection_plan,
};
use brewer_ipc::{DaemonRequest, DaemonResponse};
use brewer_process::{
    ClashControl, EngineStatus, LocalPortUnavailable, NetworkWatcher, ProcessManager,
    ProcessStatus, SessionMeta, StartConfig, SystemProxyGuard,
};
use brewer_storage::{SavedState, StateStore};
use serde::Serialize;
use tokio::sync::{Mutex as AsyncMutex, watch};
use uuid::Uuid;

pub use brewer_process::{
    ConnectionRecord, LogEntry, ProfileTest, TelemetrySnapshot, TrafficStats,
};
pub use brewer_storage::{
    CustomList, CustomListKind, Location, RoutingMode, Rule, RuleAction, Settings,
};
pub use domain_lists::DomainList;
pub use platform::{daemon_executable_path, is_elevated};
pub use profile_tests::ProfileTestBatch;
pub use profiles::{ImportResult, ProfileSummary, SubscriptionSummary};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    #[default]
    Disconnected,
    Connecting,
    Connected,
    Disconnecting,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeStatus {
    pub phase: Phase,
    pub active_profile_ids: Vec<String>,
    pub hot_switchable_ids: Vec<String>,
    pub proxy_port: Option<u16>,
    pub sing_box_installed: bool,
    pub xray_installed: bool,
    pub xray_running: bool,
    pub kill_switch_engaged: bool,
    pub using_daemon: bool,
    pub error: Option<String>,
    pub profile_test_revision: u64,
    pub profile_test_batch: Option<ProfileTestBatch>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub elevated: bool,
    pub daemon_available: bool,
    pub daemon_binary_found: bool,
    pub origin_location: Option<Location>,
    pub route_hops: Vec<Vec<String>>,
    pub profiles: Vec<ProfileSummary>,
    pub settings: Settings,
    pub status: RuntimeStatus,
    pub rules: Vec<Rule>,
    pub domain_lists: Vec<DomainList>,
    pub subscriptions: Vec<SubscriptionSummary>,
    pub profile_tests: BTreeMap<String, ProfileTest>,
    pub profile_test_errors: BTreeMap<String, String>,
}

#[derive(Default)]
struct Session {
    phase_override: Option<Phase>,
    route: Option<ActiveRoute>,
    using_daemon: bool,
    daemon_process: Option<ProcessStatus>,
    daemon_engines: Option<EngineStatus>,
    user_sys_proxy: Option<SystemProxyGuard>,
    error: Option<String>,
}

#[derive(Clone)]
struct ActiveRoute {
    profile_ids: Vec<String>,
    proxy_port: u16,
    selector_map: BTreeMap<String, String>,
}

#[derive(Default)]
struct ProfileTests {
    revision: u64,
    results: BTreeMap<String, ProfileTest>,
    errors: BTreeMap<String, String>,
    batch: Option<ProfileTestBatch>,
}

pub struct BrewerApi {
    data_dir: PathBuf,
    store: StateStore,
    domain_list_dir: PathBuf,
    saved: Mutex<SavedState>,
    session: Mutex<Session>,
    changes: watch::Sender<()>,
    cancel_connect: watch::Sender<()>,
    cancel_test: watch::Sender<()>,
    closing: AtomicBool,
    daemon_available: AtomicBool,
    operation: AsyncMutex<()>,
    profile_test: Arc<AsyncMutex<()>>,
    profile_tests: Mutex<ProfileTests>,
    processes: ProcessManager,
    http: OnceLock<reqwest::Client>,
}

impl BrewerApi {
    pub fn new(directory: PathBuf) -> Result<Self> {
        let data_dir = std::path::absolute(&directory)?;
        let store = StateStore::new(&data_dir);
        let saved = store.load()?;
        Ok(Self {
            domain_list_dir: data_dir.join("domain-lists"),
            processes: ProcessManager::new(data_dir.clone())?,
            data_dir,
            store,
            saved: Mutex::new(saved),
            session: Mutex::default(),
            changes: watch::channel(()).0,
            cancel_connect: watch::channel(()).0,
            cancel_test: watch::channel(()).0,
            closing: AtomicBool::new(false),
            daemon_available: AtomicBool::new(false),
            operation: AsyncMutex::new(()),
            profile_test: Arc::new(AsyncMutex::new(())),
            profile_tests: Mutex::default(),
            http: OnceLock::new(),
        })
    }

    pub async fn probe_daemon(&self) -> bool {
        let available = brewer_ipc::is_daemon_available().await;
        self.daemon_available.store(available, Ordering::Release);
        if available
            && let Ok(DaemonResponse::Status { process, engines }) =
                brewer_ipc::send_request(&DaemonRequest::Status).await
        {
            let proxy_needed = self
                .saved
                .lock()
                .ok()
                .is_some_and(|s| s.settings.mode == ConnectionMode::Proxy && s.settings.system_proxy);
            let mut changed = false;
            let mut enable_user_proxy_port = None;
            {
                let mut session = self
                    .session
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                if session.daemon_process.as_ref() != Some(&process) {
                    session.daemon_process = Some(process.clone());
                    changed = true;
                }
                if session.daemon_engines != Some(engines) {
                    session.daemon_engines = Some(engines);
                    changed = true;
                }
                if process.running {
                    if !session.using_daemon {
                        session.using_daemon = true;
                        changed = true;
                    }
                    if session.route.is_none()
                        && let Some(meta) = &process.meta
                    {
                        session.route = Some(ActiveRoute {
                            profile_ids: meta.active_profile_ids.clone(),
                            proxy_port: meta.proxy_port,
                            selector_map: meta.selector_map.clone(),
                        });
                        changed = true;
                    }
                    if proxy_needed
                        && session.user_sys_proxy.is_none()
                        && let Some(route) = &session.route
                    {
                        enable_user_proxy_port = Some(route.proxy_port);
                    }
                } else if !process.starting && session.using_daemon {
                    session.using_daemon = false;
                    session.route = None;
                    session.user_sys_proxy = None;
                    changed = true;
                }
            }
            if let Some(port) = enable_user_proxy_port
                && let Ok(guard) = SystemProxyGuard::enable(port)
            {
                let mut session = self
                    .session
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                if session.using_daemon && session.user_sys_proxy.is_none() {
                    session.user_sys_proxy = Some(guard);
                }
            }
            if changed {
                self.changes.send_replace(());
            }
        } else if !available {
            let mut session = self
                .session
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if session.using_daemon || session.daemon_process.is_some() {
                session.using_daemon = false;
                session.daemon_process = None;
                session.daemon_engines = None;
                session.user_sys_proxy = None;
                drop(session);
                self.changes.send_replace(());
            }
        }
        available
    }

    pub fn spawn_background_monitors(self: &Arc<Self>) {
        let api = Arc::clone(self);
        tokio::spawn(async move {
            let watcher = NetworkWatcher::start();
            let mut rx = watcher.subscribe();
            let mut daemon_poll = tokio::time::interval(Duration::from_secs(3));
            daemon_poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

            loop {
                tokio::select! {
                    _ = daemon_poll.tick() => {
                        if api.closing.load(Ordering::Acquire) {
                            return;
                        }
                        let _ = api.probe_daemon().await;
                    }
                    changed = rx.changed() => {
                        if changed.is_err() || api.closing.load(Ordering::Acquire) {
                            return;
                        }
                        // Debounce rapid interface changes after wake-from-sleep / Wi-Fi switch.
                        tokio::time::sleep(Duration::from_secs(3)).await;
                        if api.closing.load(Ordering::Acquire) {
                            return;
                        }
                        let _ = api.probe_daemon().await;
                        let st = api.status();
                        // If the user was connected and the engine dropped during sleep/switch, recover cleanly.
                        let should_recover = st.phase == Phase::Disconnected
                            && st.error.is_some()
                            && !st.kill_switch_engaged;
                        if should_recover {
                            let _ = api.connect().await;
                        }
                    }
                }
            }
        });
    }

    pub fn snapshot(&self) -> Result<Snapshot> {
        let state = self.saved.lock().map_err(|_| lock_error())?;
        let (profile_tests, profile_test_errors, revision, batch) = {
            let tests = self.profile_tests.lock().map_err(|_| lock_error())?;
            (
                tests.results.clone(),
                tests.errors.clone(),
                tests.revision,
                tests.batch.clone(),
            )
        };
        let mut status = self.status();
        status.profile_test_revision = revision;
        status.profile_test_batch = batch;
        Ok(Snapshot {
            elevated: is_elevated(),
            daemon_available: self.daemon_available.load(Ordering::Acquire),
            daemon_binary_found: daemon_executable_path().is_some(),
            origin_location: state.origin_location.clone(),
            route_hops: compute_route_hops(&state),
            profiles: state
                .profiles
                .iter()
                .map(|profile| ProfileSummary::new(profile, &state))
                .collect(),
            settings: state.settings.clone(),
            status,
            rules: state.rules.clone(),
            domain_lists: self.domain_lists(&state),
            subscriptions: state
                .subscriptions
                .iter()
                .map(SubscriptionSummary::from)
                .collect(),
            profile_tests,
            profile_test_errors,
        })
    }

    pub fn status(&self) -> RuntimeStatus {
        let local_process = self.processes.subscribe().borrow().clone();
        let local_engines = self.processes.engines();
        let session = self
            .session
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let daemon_active = session.using_daemon
            || (self.daemon_available.load(Ordering::Acquire)
                && session
                    .daemon_process
                    .as_ref()
                    .is_some_and(|p| p.running || p.starting || p.kill_switch_engaged));
        let process = if daemon_active {
            session.daemon_process.clone().unwrap_or(local_process)
        } else {
            local_process
        };
        let engines = if self.daemon_available.load(Ordering::Acquire) {
            session.daemon_engines.unwrap_or(local_engines)
        } else {
            local_engines
        };
        let (profile_test_revision, profile_test_batch) = self.profile_test_state();
        let phase = session.phase_override.unwrap_or({
            if process.running {
                Phase::Connected
            } else if process.starting {
                Phase::Connecting
            } else {
                Phase::Disconnected
            }
        });
        let route = session.route.as_ref().filter(|_| process.running);
        RuntimeStatus {
            phase,
            active_profile_ids: route.map_or_else(Vec::new, |route| route.profile_ids.clone()),
            hot_switchable_ids: route
                .map_or_else(Vec::new, |route| route.selector_map.keys().cloned().collect()),
            proxy_port: route.map(|route| route.proxy_port),
            sing_box_installed: engines.sing_box_installed,
            xray_installed: engines.xray_installed,
            xray_running: process.xray,
            kill_switch_engaged: process.kill_switch_engaged,
            using_daemon: daemon_active,
            error: session.error.clone().or(process.error),
            profile_test_revision,
            profile_test_batch,
        }
    }

    pub async fn watch_status(&self, mut emit: impl FnMut(RuntimeStatus)) {
        let mut local = self.changes.subscribe();
        let mut process = self.processes.subscribe();
        let mut previous = None;
        loop {
            let status = self.status();
            if previous.as_ref() != Some(&status) {
                emit(status.clone());
                previous = Some(status);
            }
            tokio::select! {
                result = local.changed() => if result.is_err() { return },
                result = process.changed() => if result.is_err() { return },
            }
        }
    }

    pub async fn update_settings(&self, settings: Settings) -> Result<()> {
        let _operation = self.operation.lock().await;
        self.ensure_disconnected()?;
        self.apply_settings_locked(settings)
    }

    /// Saves settings and, if currently connected, automatically reconnects cleanly in 1 click.
    pub async fn update_settings_and_apply(&self, settings: Settings) -> Result<RuntimeStatus> {
        let was_connected = self.status().phase == Phase::Connected;
        if was_connected {
            let _ = self.disconnect().await?;
        }
        {
            let _operation = self.operation.lock().await;
            self.apply_settings_locked(settings)?;
        }
        if was_connected {
            self.connect().await
        } else {
            Ok(self.status())
        }
    }

    fn apply_settings_locked(&self, settings: Settings) -> Result<()> {
        ensure!(settings.port != 0, "Укажите порт от 1 до 65535");
        let autostart = settings.autostart;
        self.mutate(|state| {
            validate_route(state, &settings.default_route())?;
            state.settings = settings;
            Ok(())
        })?;
        let _ = platform::set_autostart(autostart);
        Ok(())
    }

    pub async fn save_rules(&self, rules: Vec<Rule>) -> Result<()> {
        let _operation = self.operation.lock().await;
        self.ensure_disconnected()?;
        self.apply_rules_locked(rules)
    }

    /// Presets are drafts. Store them without touching the live tunnel.
    pub async fn add_preset(&self, key: &str) -> Result<()> {
        let (name, processes): (_, &[&str]) = match key {
            "steam" => ("Steam", &["steam.exe", "steamwebhelper.exe", "SteamService.exe"]),
            "epic" => ("Epic Games", &["EpicGamesLauncher.exe", "EpicWebHelper.exe"]),
            "deluge" => ("Torrent (Deluge)", &["deluge.exe", "deluge-gtk.exe", "deluged.exe",
                "deluge-console.exe", "deluge-web.exe", "deluge-debug.exe", "deluged-debug.exe", "deluge-web-debug.exe"]),
            _ => bail!("Неизвестный шаблон"),
        };
        let _operation = self.operation.lock().await;
        self.mutate(|state| {
            ensure!(!state.rules.iter().any(|r| r.name.trim().eq_ignore_ascii_case(name)),
                "{name} — группа уже существует");
            state.rules.push(Rule {
                id: Uuid::new_v4().to_string(), name: name.into(), enabled: false,
                processes: processes.iter().map(|p| p.to_string()).collect(),
                domains: vec![], domain_lists: vec![], action: RuleAction::Profile,
                profile_id: None, chain_profile_ids: vec![],
            });
            Ok(())
        })
    }

    /// Saves rules and, if currently connected, automatically reconnects cleanly in 1 click.
    pub async fn save_rules_and_apply(&self, rules: Vec<Rule>) -> Result<RuntimeStatus> {
        {
            let _operation = self.operation.lock().await;
            let unchanged = {
                let state = self.saved.lock().map_err(|_| lock_error())?;
                self.validate_rules(&state, &rules)?;
                same_active_rules(&state.rules, &rules)
            };
            if unchanged {
                self.mutate(|state| { state.rules = rules; Ok(()) })?;
                return Ok(self.status());
            }
        }
        let was_connected = self.status().phase == Phase::Connected;
        if was_connected {
            let _ = self.disconnect().await?;
        }
        {
            let _operation = self.operation.lock().await;
            self.apply_rules_locked(rules)?;
        }
        if was_connected {
            self.connect().await
        } else {
            Ok(self.status())
        }
    }

    fn apply_rules_locked(&self, rules: Vec<Rule>) -> Result<()> {
        self.mutate(|state| {
            self.validate_rules(state, &rules)?;
            state.rules = rules;
            Ok(())
        })
    }

    fn validate_rules(&self, state: &SavedState, rules: &[Rule]) -> Result<()> {
            let mut ids = std::collections::HashSet::new();
            for rule in rules {
                ensure!(
                    !rule.name.trim().is_empty(),
                    "У каждой группы должно быть название"
                );
                ensure!(
                    ids.insert(&rule.id),
                    "Идентификаторы групп должны быть уникальными"
                );
                if rule.enabled {
                    self.resolve_domain_lists(state, &rule.domain_lists)?;
                    ensure!(
                        !rule.domain_lists.is_empty()
                            || rule
                                .domains
                                .iter()
                                .chain(&rule.processes)
                                .any(|entry| !entry.trim().is_empty()),
                        "Добавьте домен, приложение или список в группу «{}»",
                        rule.name
                    );
                    let target = rule.target().context("Выберите профиль для группы")?;
                    validate_route(state, &target)?;
                }
            }
        Ok(())
    }

    /// Enables or disables the main split-routing logic and switches between Whitelist and Blacklist modes.
    pub async fn set_routing_logic(
        &self,
        enabled: bool,
        mode: RoutingMode,
    ) -> Result<RuntimeStatus> {
        let mut settings = {
            let state = self.saved.lock().map_err(|_| lock_error())?;
            state.settings.clone()
        };
        settings.routing_enabled = enabled;
        settings.routing_mode = mode;
        self.update_settings_and_apply(settings).await
    }

    /// Activates or deactivates a list on the main routing mode.
    /// Automatically downloads the list if activating an uninstalled catalog list.
    pub async fn toggle_active_list(&self, list_id: &str, active: bool) -> Result<RuntimeStatus> {
        if active {
            let installed = {
                let state = self.saved.lock().map_err(|_| lock_error())?;
                self.is_list_installed(&state, list_id)
            };
            if !installed {
                self.download_domain_list(list_id).await?;
            }
        }
        let mut settings = {
            let state = self.saved.lock().map_err(|_| lock_error())?;
            state.settings.clone()
        };
        if active {
            if !settings.active_list_ids.iter().any(|id| id == list_id) {
                settings.active_list_ids.push(list_id.to_owned());
            }
            settings.routing_enabled = true;
        } else {
            settings.active_list_ids.retain(|id| id != list_id);
        }
        self.update_settings_and_apply(settings).await
    }

    /// Hot-switches the default profile via Clash API `selector` without dropping TUN.
    /// Falls back to a clean reconnect (or clean disconnect when switching to Direct with no rules)
    /// if the target profile isn't hot-switchable.
    pub async fn hot_switch_profile(&self, profile_id: Option<String>) -> Result<RuntimeStatus> {
        let (next_settings, has_effective_rules, is_blacklist) = {
            let state = self.saved.lock().map_err(|_| lock_error())?;
            let mut settings = state.settings.clone();
            settings.selected_profile_id = profile_id.clone();
            settings.chain_profile_ids.clear();
            validate_route(&state, &settings.default_route())?;
            let blacklist =
                settings.routing_enabled && settings.routing_mode == RoutingMode::Blacklist;
            let active_list_count = settings
                .active_list_ids
                .iter()
                .filter(|id| {
                    domain_lists::list_matches_mode(
                        domain_lists::list_role(&state, id),
                        settings.routing_mode,
                    )
                })
                .count();
            let has_rules = settings.routing_enabled
                && (state.rules.iter().any(|r| r.enabled) || active_list_count > 0);
            (settings, has_rules, blacklist)
        };

        // IMPORTANT: read status BEFORE acquiring `self.session` to avoid non-reentrant mutex deadlock.
        let connected = self.status().phase == Phase::Connected;

        // Switching away from the only server to "Direct" when no routing rules are enabled:
        // cleanly disconnect instead of trying to reconnect with an empty route.
        if profile_id.is_none() && (!has_effective_rules || is_blacklist) {
            if connected {
                let _ = self.disconnect().await?;
            }
            {
                let _operation = self.operation.lock().await;
                self.apply_settings_locked(next_settings)?;
            }
            self.changes.send_replace(());
            return Ok(self.status());
        }

        // Only hot-switch live when switching to a concrete VPN profile present in `selector_map`
        // and not in Blacklist mode (Blacklist routes lists through the selected VPN outbound).
        let live_switch = if connected
            && !is_blacklist
            && let Some(key) = profile_id.as_deref()
        {
            let session = self
                .session
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            session
                .route
                .as_ref()
                .and_then(|r| r.selector_map.get(key).cloned())
                .map(|tag| (tag, session.using_daemon))
        } else {
            None
        };

        if let Some((outbound_tag, use_daemon)) = live_switch {
            if use_daemon {
                match brewer_ipc::send_request(&DaemonRequest::SwitchSelector {
                    selector: DEFAULT_SELECTOR.to_owned(),
                    outbound_tag,
                })
                .await?
                {
                    DaemonResponse::Ok => {}
                    DaemonResponse::Error { message } => bail!(message),
                    _ => bail!("Неожиданный ответ службы"),
                }
            } else {
                self.processes
                    .switch_selector(DEFAULT_SELECTOR, &outbound_tag)
                    .await?;
            }
            self.mutate(|state| {
                state.settings = next_settings;
                Ok(())
            })?;
            // Update active_profile_ids cleanly for globe/UI badges.
            let state = self.saved.lock().map_err(|_| lock_error())?.clone();
            let mut active = Vec::new();
            if let Some(id) = state.settings.selected_profile_id {
                active.push(id);
            }
            for rule in state.rules.iter().filter(|r| r.enabled) {
                match rule.target() {
                    Some(RouteTarget::Profile { id }) if !active.contains(&id) => active.push(id),
                    Some(RouteTarget::Chain { profiles }) => {
                        for id in profiles {
                            if !active.contains(&id) {
                                active.push(id);
                            }
                        }
                    }
                    _ => {}
                }
            }
            {
                let mut session = self
                    .session
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if let Some(route) = &mut session.route {
                    route.profile_ids = active;
                }
            }
            self.changes.send_replace(());
            return Ok(self.status());
        }

        // Fallback: save settings and reconnect cleanly if connected.
        self.update_settings_and_apply(next_settings).await
    }

    pub async fn connect(&self) -> Result<RuntimeStatus> {
        let mut cancel = self.cancel_connect.subscribe();
        let _operation = self.operation.lock().await;
        ensure!(
            !self.closing.load(Ordering::Acquire),
            "BREWER-E завершает работу"
        );
        if self.status().phase == Phase::Connected {
            return Ok(self.status());
        }
        // If user explicitly consented to origin location and we don't have it yet,
        // capture real ISP origin BEFORE bringing up the VPN tunnel (2s bounded).
        let should_detect_origin = self
            .saved
            .lock()
            .ok()
            .is_some_and(|s| s.settings.share_origin_location && s.origin_location.is_none());
        if should_detect_origin {
            let _ = tokio::time::timeout(Duration::from_secs(2), self.detect_origin_location()).await;
        }

        let use_daemon = self.probe_daemon().await;
        self.set_session(Some(Phase::Connecting), None, use_daemon, None);
        let started = tokio::select! {
            biased;
            _ = cancel.changed() => None,
            result = self.start_session(use_daemon) => Some(result),
        };
        let result = match started {
            Some(result) => result,
            None => {
                let _ = self.stop_engine(use_daemon).await;
                Err(anyhow::anyhow!("Подключение отменено"))
            }
        };
        match result {
            Ok(route) => {
                if use_daemon {
                    let _ = self.probe_daemon().await;
                }
                // Manage Windows per-user HKCU System Proxy inside the user GUI process when
                // using the SYSTEM daemon (daemon's HKCU is `.DEFAULT`, not the user's session).
                let need_user_proxy = use_daemon
                    && self.saved.lock().ok().is_some_and(|s| {
                        s.settings.mode == ConnectionMode::Proxy && s.settings.system_proxy
                    });
                let user_proxy = if need_user_proxy {
                    Some(SystemProxyGuard::enable(route.proxy_port)?)
                } else {
                    None
                };
                {
                    let mut session = self
                        .session
                        .lock()
                        .unwrap_or_else(|error| error.into_inner());
                    session.phase_override = None;
                    session.route = Some(route);
                    session.using_daemon = use_daemon;
                    session.user_sys_proxy = user_proxy;
                    session.error = None;
                }
                self.changes.send_replace(());
                Ok(self.status())
            }
            Err(error) => {
                self.set_session(None, None, use_daemon, Some(format!("{error:#}")));
                Err(error)
            }
        }
    }

    async fn start_session(&self, use_daemon: bool) -> Result<ActiveRoute> {
        let state = self.saved.lock().map_err(|_| lock_error())?.clone();
        if matches!(state.settings.mode, ConnectionMode::Tun) {
            tun::ensure_available()?;
            ensure!(
                use_daemon || is_elevated(),
                "Для TUN установите службу BREWER-E или запустите от имени администратора"
            );
        }
        // Compile any uncompiled local JSON lists to binary .srs if sing-box is installed.
        let mut used_list_ids: Vec<String> = state
            .rules
            .iter()
            .filter(|r| r.enabled)
            .flat_map(|r| r.domain_lists.iter().cloned())
            .collect();
        if state.settings.routing_enabled {
            for id in &state.settings.active_list_ids {
                if !used_list_ids.contains(id) {
                    used_list_ids.push(id.clone());
                }
            }
        }
        self.ensure_compiled_rule_sets(&used_list_ids).await;

        let direct_ipv6 = if matches!(state.settings.mode, ConnectionMode::Tun) {
            tun::has_physical_ipv6()
        } else {
            true
        };
        let (default_route, rules) = self.build_effective_plan_routes(&state)?;

        let hot_switch_profiles: Vec<String> = state
            .profiles
            .iter()
            .filter(|p| !p.requires_xray())
            .map(|p| p.id.clone())
            .collect();

        let mut options = PlanOptions {
            mode: state.settings.mode,
            mixed_port: state.settings.port,
            xray_enabled: state.settings.xray_enabled,
            bypass_lan: state.settings.bypass_lan,
            direct_ipv6,
            default_route,
            rules,
            clash_api: None,
            hot_switch_profiles,
        };
        let active_ids: Vec<_> = active_profile_ids(&options)
            .into_iter()
            .map(str::to_owned)
            .collect();
        ensure!(
            !active_ids.is_empty() || !options.rules.is_empty(),
            "Выберите профиль или настройте группу маршрутизации"
        );

        let mut retries = 2;
        loop {
            let proxy_port = platform::available_proxy_port(state.settings.port)?;
            let clash_port = platform::free_loopback_port(proxy_port)?;
            let clash_secret = Uuid::new_v4().simple().to_string();
            options.mixed_port = proxy_port;
            options.clash_api = Some(ClashApiConfig {
                port: clash_port,
                secret: clash_secret.clone(),
            });

            let plan = routed_connection_plan(&state.profiles, &options)?;
            let route = ActiveRoute {
                profile_ids: active_ids.clone(),
                proxy_port,
                selector_map: plan.selector_map,
            };
            self.set_session(Some(Phase::Connecting), Some(route.clone()), use_daemon, None);

            let system_proxy_port = (!use_daemon
                && state.settings.mode == ConnectionMode::Proxy
                && state.settings.system_proxy)
                .then_some(proxy_port);
            let kill_switch =
                state.settings.mode == ConnectionMode::Tun && state.settings.kill_switch;

            let start_cfg = StartConfig {
                sing_box: plan.sing_box,
                xray: plan.xray,
                ready_ports: plan.ready_ports,
                clash_api: Some(ClashControl {
                    port: clash_port,
                    secret: clash_secret,
                    outbound_labels: plan.outbound_labels,
                }),
                system_proxy_port,
                kill_switch,
                meta: Some(SessionMeta {
                    proxy_port,
                    active_profile_ids: route.profile_ids.clone(),
                    selector_map: route.selector_map.clone(),
                }),
            };

            let result = self.start_engine(use_daemon, start_cfg).await;
            match result {
                Ok(()) => return Ok(route),
                Err(error)
                    if retries > 0
                        && error
                            .downcast_ref::<LocalPortUnavailable>()
                            .is_some_and(|unavailable| unavailable.port == proxy_port) =>
                {
                    retries -= 1
                }
                Err(error) => return Err(error),
            }
        }
    }

    async fn start_engine(&self, use_daemon: bool, config: StartConfig) -> Result<()> {
        if use_daemon {
            match brewer_ipc::send_request(&DaemonRequest::Start {
                config: Box::new(config),
            })
            .await?
            {
                DaemonResponse::Ok => Ok(()),
                DaemonResponse::Error { message } => bail!(message),
                _ => bail!("Неожиданный ответ службы при запуске"),
            }
        } else {
            self.processes.start(config).await
        }
    }

    async fn stop_engine(&self, use_daemon: bool) -> Result<()> {
        if use_daemon {
            match brewer_ipc::send_request(&DaemonRequest::Stop).await? {
                DaemonResponse::Ok => Ok(()),
                DaemonResponse::Error { message } => bail!(message),
                _ => bail!("Неожиданный ответ службы при остановке"),
            }
        } else {
            self.processes.stop().await
        }
    }

    pub(crate) async fn compile_rule_set_file(&self, source: &Path, output: &Path) -> Result<bool> {
        if self.daemon_available.load(Ordering::Acquire)
            && let Ok(DaemonResponse::Compiled { compiled }) =
                brewer_ipc::send_request(&DaemonRequest::CompileRuleSet {
                    source: source.to_path_buf(),
                    output: output.to_path_buf(),
                })
                .await
        {
            return Ok(compiled);
        }
        self.processes.compile_rule_set(source, output).await
    }

    pub async fn disconnect(&self) -> Result<RuntimeStatus> {
        self.cancel_connect.send_replace(());
        let _operation = self.operation.lock().await;
        let use_daemon = {
            let mut session = self
                .session
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            session.user_sys_proxy = None;
            session.using_daemon || self.daemon_available.load(Ordering::Acquire)
        };
        self.set_session(Some(Phase::Disconnecting), None, use_daemon, None);
        let result = self.stop_engine(use_daemon).await;
        if use_daemon {
            let _ = self.probe_daemon().await;
        }
        self.set_session(
            None,
            None,
            false,
            result.as_ref().err().map(|err| format!("{err:#}")),
        );
        result.map(|_| self.status())
    }

    pub async fn disarm_kill_switch(&self) -> Result<RuntimeStatus> {
        if self.daemon_available.load(Ordering::Acquire) {
            let _ = brewer_ipc::send_request(&DaemonRequest::DisarmKillSwitch).await;
            let _ = self.probe_daemon().await;
        }
        self.processes.disarm_kill_switch();
        self.changes.send_replace(());
        Ok(self.status())
    }

    pub async fn telemetry(&self) -> Result<TelemetrySnapshot> {
        if self.status().phase != Phase::Connected {
            return Ok(TelemetrySnapshot::default());
        }
        let use_daemon = self
            .session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .using_daemon;
        if use_daemon {
            match brewer_ipc::send_request(&DaemonRequest::Telemetry).await? {
                DaemonResponse::Telemetry { snapshot } => Ok(snapshot),
                DaemonResponse::Error { message } => bail!(message),
                _ => Ok(TelemetrySnapshot::default()),
            }
        } else {
            self.processes.telemetry().await
        }
    }

    pub async fn logs_async(&self) -> Vec<LogEntry> {
        if self.daemon_available.load(Ordering::Acquire)
            && let Ok(DaemonResponse::Logs { entries }) =
                brewer_ipc::send_request(&DaemonRequest::Logs).await
        {
            return entries;
        }
        self.processes.logs()
    }

    pub fn logs(&self) -> Vec<LogEntry> {
        self.processes.logs()
    }

    fn ensure_service_idle(&self) -> Result<()> {
        let status = self.status();
        ensure!(
            status.phase == Phase::Disconnected && !status.kill_switch_engaged,
            "Перед изменением службы отключите VPN и блокировку трафика"
        );
        Ok(())
    }

    pub async fn install_daemon(&self) -> Result<()> {
        let _operation = self.operation.lock().await;
        self.ensure_service_idle()?;
        let dir = self.data_dir.clone();
        tokio::task::spawn_blocking(move || platform::install_daemon_service(&dir))
            .await
            .context("Ошибка задачи установки службы")??;
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Ok(brewer_ipc::DaemonResponse::Pong { version, .. }) =
                    brewer_ipc::send_request(&brewer_ipc::DaemonRequest::Ping).await
                    && version == env!("CARGO_PKG_VERSION")
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }).await.context("Служба не подтвердила запуск нужной версии")?;
        self.daemon_available.store(true, Ordering::Release);
        let _ = self.mutate(|state| {
            state.settings.daemon_prompt_dismissed = true;
            Ok(())
        });
        self.changes.send_replace(());
        Ok(())
    }

    /// Installs & starts the Windows Service daemon and configures BREWER-E to start
    /// automatically with Windows minimized in tray in disconnected mode (`auto_connect = false`).
    pub async fn setup_daemon_autostart(&self) -> Result<()> {
        self.install_daemon().await?;
        self.mutate(|state| {
            state.settings.autostart = true;
            state.settings.auto_connect = false;
            state.settings.daemon_prompt_dismissed = true;
            Ok(())
        })?;
        platform::set_autostart(true)?;
        self.changes.send_replace(());
        Ok(())
    }

    pub fn dismiss_daemon_prompt(&self) -> Result<()> {
        self.mutate(|state| {
            state.settings.daemon_prompt_dismissed = true;
            Ok(())
        })?;
        self.changes.send_replace(());
        Ok(())
    }

    /// Toggles user consent for auto-detecting origin & server coordinates for the 3D globe.
    pub async fn set_origin_sharing(&self, enabled: bool) -> Result<Option<String>> {
        self.mutate(|state| {
            state.settings.share_origin_location = enabled;
            if !enabled {
                state.origin_location = None;
            }
            Ok(())
        })?;
        self.changes.send_replace(());

        if !enabled {
            return Ok(Some(
                "Ваша точка скрыта и автоопределение местоположения отключено.".to_owned(),
            ));
        }

        let connected = self.status().phase == Phase::Connected;
        let ids_to_locate: Vec<String> = {
            let state = self.saved.lock().map_err(|_| lock_error())?;
            let mut ids: Vec<String> = compute_route_hops(&state)
                .into_iter()
                .flatten()
                .collect();
            for p in state.profiles.iter().take(12) {
                if !ids.contains(&p.id) {
                    ids.push(p.id.clone());
                }
            }
            ids
        };

        let mut notice = None;
        if connected {
            notice = Some(
                "Серверы определяются. Ваша исходная точка определится после отключения (чтобы не перепутать с IP VPN)."
                    .to_owned(),
            );
        } else if let Err(err) = self.detect_origin_location().await {
            notice = Some(format!("Не удалось определить ваш город: {err:#}"));
        }

        self.auto_locate_missing_profiles(&ids_to_locate).await;
        self.changes.send_replace(());
        Ok(notice)
    }

    /// Auto-locates missing server coordinates for configured routes when consent is enabled.
    pub async fn auto_locate_active(&self) {
        let ids: Vec<String> = {
            let Ok(state) = self.saved.lock() else {
                return;
            };
            if !state.settings.share_origin_location {
                return;
            }
            compute_route_hops(&state).into_iter().flatten().collect()
        };
        if ids.is_empty() {
            return;
        }
        self.auto_locate_missing_profiles(&ids).await;
        self.changes.send_replace(());
    }

    pub async fn uninstall_daemon(&self) -> Result<()> {
        let _operation = self.operation.lock().await;
        self.ensure_service_idle()?;
        tokio::task::spawn_blocking(platform::uninstall_daemon_service)
            .await
            .context("Ошибка задачи удаления службы")??;
        self.daemon_available.store(false, Ordering::Release);
        {
            let mut session = self.session.lock().unwrap_or_else(|e| e.into_inner());
            session.daemon_process = None;
            session.daemon_engines = None;
            session.using_daemon = false;
        }
        self.changes.send_replace(());
        Ok(())
    }

    pub fn export_backup(&self, passphrase: &str) -> Result<Vec<u8>> {
        let state = self.saved.lock().map_err(|_| lock_error())?;
        brewer_storage::export_backup(&state, passphrase)
    }

    pub async fn import_backup(&self, bytes: &[u8], passphrase: &str) -> Result<()> {
        let _operation = self.operation.lock().await;
        self.ensure_disconnected()?;
        let restored = brewer_storage::import_backup(bytes, passphrase)?;
        let autostart = restored.settings.autostart;
        self.mutate(|state| {
            *state = restored;
            Ok(())
        })?;
        let _ = platform::set_autostart(autostart);
        Ok(())
    }

    pub async fn shutdown(&self) {
        self.closing.store(true, Ordering::Release);
        self.cancel_profile_tests();
        let st = self.status();
        if st.phase != Phase::Disconnected || st.kill_switch_engaged {
            let _ = self.disconnect().await;
        } else {
            self.session
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .user_sys_proxy = None;
        }
        let _test = self.profile_test.lock().await;
    }

    fn ensure_disconnected(&self) -> Result<()> {
        ensure!(
            self.status().phase == Phase::Disconnected,
            "Отключитесь перед изменением маршрутов"
        );
        Ok(())
    }

    fn mutate<T>(&self, change: impl FnOnce(&mut SavedState) -> Result<T>) -> Result<T> {
        let mut saved = self.saved.lock().map_err(|_| lock_error())?;
        let mut next = saved.clone();
        let result = change(&mut next)?;
        self.store.save(&next)?;
        *saved = next;
        Ok(result)
    }

    fn build_effective_plan_routes(
        &self,
        state: &SavedState,
    ) -> Result<(RouteTarget, Vec<RouteRule>)> {
        let configured_default = state.settings.default_route();
        if !state.settings.routing_enabled {
            return Ok((configured_default, Vec::new()));
        }

        let mut rules = state
            .rules
            .iter()
            .filter(|rule| rule.enabled)
            .map(|rule| {
                let resolved = self.resolve_domain_lists(state, &rule.domain_lists)?;
                Ok(RouteRule {
                    name: rule.name.clone(),
                    target: rule.target().context("Выберите профиль для группы")?,
                    domains: rule.domains.clone(),
                    processes: rule.processes.clone(),
                    domain_lists: resolved.domains,
                    ip_lists: resolved.ips,
                    enabled: true,
                })
            })
            .collect::<Result<Vec<_>>>()?;

        let matching_ids: Vec<String> = state
            .settings
            .active_list_ids
            .iter()
            .filter(|id| {
                domain_lists::list_matches_mode(
                    domain_lists::list_role(state, id),
                    state.settings.routing_mode,
                )
            })
            .cloned()
            .collect();

        match state.settings.routing_mode {
            RoutingMode::Whitelist => {
                if !matching_ids.is_empty() {
                    let resolved = self.resolve_domain_lists(state, &matching_ids)?;
                    rules.push(RouteRule {
                        name: "Белый список (обход)".to_owned(),
                        target: RouteTarget::Direct,
                        domains: Vec::new(),
                        processes: Vec::new(),
                        domain_lists: resolved.domains,
                        ip_lists: resolved.ips,
                        enabled: true,
                    });
                }
                Ok((configured_default, rules))
            }
            RoutingMode::Blacklist => {
                if !matching_ids.is_empty() {
                    ensure!(
                        matches!(
                            configured_default,
                            RouteTarget::Profile { .. } | RouteTarget::Chain { .. }
                        ),
                        "Выберите VPN-профиль для работы чёрного списка"
                    );
                    let resolved = self.resolve_domain_lists(state, &matching_ids)?;
                    rules.push(RouteRule {
                        name: "Чёрный список (через VPN)".to_owned(),
                        target: configured_default,
                        domains: Vec::new(),
                        processes: Vec::new(),
                        domain_lists: resolved.domains,
                        ip_lists: resolved.ips,
                        enabled: true,
                    });
                }
                Ok((RouteTarget::Direct, rules))
            }
        }
    }

    fn set_session(
        &self,
        phase: Option<Phase>,
        route: Option<ActiveRoute>,
        using_daemon: bool,
        error: Option<String>,
    ) {
        let mut session = self
            .session
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        session.phase_override = phase;
        if route.is_none() {
            session.user_sys_proxy = None;
        }
        session.route = route;
        session.using_daemon = using_daemon;
        session.error = error;
        self.changes.send_replace(());
    }

    fn http(&self) -> Result<&reqwest::Client> {
        if let Some(http) = self.http.get() {
            return Ok(http);
        }
        let http = reqwest::Client::builder()
            .user_agent(concat!("BREWER-E/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(25))
            .pool_idle_timeout(Duration::from_secs(15))
            .build()
            .context("Не удалось создать HTTP-клиент")?;
        Ok(self.http.get_or_init(|| http))
    }
}

fn validate_route(state: &SavedState, route: &RouteTarget) -> Result<()> {
    match route {
        RouteTarget::Profile { id } => {
            profiles::find_profile(state, id)?;
        }
        RouteTarget::Chain { profiles } => {
            let unique: std::collections::HashSet<_> = profiles.iter().collect();
            ensure!(
                (2..=3).contains(&profiles.len()) && profiles.len() == unique.len(),
                "В цепочке должно быть 2–3 разных профиля"
            );
            for id in profiles {
                profiles::find_profile(state, id)?;
            }
        }
        RouteTarget::Direct | RouteTarget::Block => {}
    }
    Ok(())
}

fn compute_route_hops(state: &SavedState) -> Vec<Vec<String>> {
    let mut routes: Vec<Vec<String>> = Vec::new();
    let mut push_target = |target: RouteTarget| {
        let hops = match target {
            RouteTarget::Profile { id } => vec![id],
            RouteTarget::Chain { profiles } if !profiles.is_empty() => profiles,
            _ => return,
        };
        if !routes.contains(&hops) {
            routes.push(hops);
        }
    };
    push_target(state.settings.default_route());
    if state.settings.routing_enabled {
        for rule in state.rules.iter().filter(|r| r.enabled) {
            if let Some(target) = rule.target() {
                push_target(target);
            }
        }
    }
    routes
}

fn same_active_rules(before: &[Rule], after: &[Rule]) -> bool {
    before.iter().filter(|r| r.enabled).eq(after.iter().filter(|r| r.enabled))
}

fn lock_error() -> anyhow::Error {
    anyhow::anyhow!("Не удалось открыть состояние BREWER-E")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_changes_require_idle_session() {
        let dir = tempfile::tempdir().unwrap();
        let api = BrewerApi::new(dir.path().into()).unwrap();
        api.ensure_service_idle().unwrap();
        api.daemon_available.store(true, Ordering::Release);
        for (running, starting, kill_switch_engaged) in [
            (true, false, false), (false, true, false), (false, false, true)
        ] {
            api.session.lock().unwrap().daemon_process = Some(ProcessStatus {
                running, starting, kill_switch_engaged, ..Default::default()
            });
            assert!(api.ensure_service_idle().is_err());
        }
    }

    #[tokio::test]
    async fn disabled_presets_persist_without_affecting_routes() {
        let dir = tempfile::tempdir().unwrap();
        let api = BrewerApi::new(dir.path().into()).unwrap();
        let before = api.snapshot().unwrap();
        for key in ["steam", "epic", "deluge"] {
            api.add_preset(key).await.unwrap();
            assert!(api.add_preset(key).await.is_err());
        }
        let after = BrewerApi::new(dir.path().into()).unwrap().snapshot().unwrap();
        assert_eq!(before.settings, after.settings);
        assert!(same_active_rules(&before.rules, &after.rules));
        assert_eq!(after.rules.len(), before.rules.len() + 3);
        assert!(after.rules.last().unwrap().processes.iter().any(|p| p == "deluged.exe"));
        let mut changed = after.rules;
        changed.last_mut().unwrap().enabled = true;
        assert!(!same_active_rules(&before.rules, &changed));
        assert!(api.save_rules_and_apply(changed).await.is_err());
    }

    #[tokio::test]
    async fn hot_switch_from_only_profile_to_direct_never_deadlocks() {
        let temp = tempfile::tempdir().expect("tempdir");
        let api = BrewerApi::new(temp.path().to_path_buf()).expect("api");
        let vless = "vless://11111111-1111-1111-1111-111111111111@1.2.3.4:443?security=tls&sni=example.com#OnlyServer";
        let imported = api.import_profiles(vless).await.expect("import");
        assert_eq!(imported.added, 1);

        let snap = api.snapshot().expect("snapshot");
        let only_id = snap.profiles[0].id.clone();
        assert_eq!(snap.settings.selected_profile_id.as_deref(), Some(only_id.as_str()));

        // Must complete immediately without deadlocking on `self.session`.
        let status = tokio::time::timeout(Duration::from_secs(2), api.hot_switch_profile(None))
            .await
            .expect("hot_switch_profile timed out (deadlock!)")
            .expect("switch to direct");
        assert_eq!(status.phase, Phase::Disconnected);
        assert_eq!(api.snapshot().unwrap().settings.selected_profile_id, None);

        // Switch back to the only server.
        let status = tokio::time::timeout(
            Duration::from_secs(2),
            api.hot_switch_profile(Some(only_id.clone())),
        )
        .await
        .expect("switch back timed out")
        .expect("switch back");
        assert_eq!(status.phase, Phase::Disconnected);
        assert_eq!(
            api.snapshot().unwrap().settings.selected_profile_id.as_deref(),
            Some(only_id.as_str())
        );
    }

    #[tokio::test]
    async fn routing_logic_switches_between_disabled_whitelist_and_blacklist() {
        let temp = tempfile::tempdir().expect("tempdir");
        let api = BrewerApi::new(temp.path().to_path_buf()).expect("api");
        let vless = "vless://11111111-1111-1111-1111-111111111111@1.2.3.4:443?security=tls&sni=example.com#MainVPN";
        api.import_profiles(vless).await.expect("import");
        std::fs::create_dir_all(&api.domain_list_dir).unwrap();
        std::fs::write(
            api.domain_list_dir.join("ru.json"),
            br#"{"version":2,"rules":[{"domain_suffix":["ru"]}]}"#,
        )
        .unwrap();
        std::fs::write(
            api.domain_list_dir.join("ru-ip.json"),
            br#"{"version":2,"rules":[{"ip_cidr":["5.5.5.0/24"]}]}"#,
        )
        .unwrap();
        std::fs::write(
            api.domain_list_dir.join("ru-black-lite.json"),
            br#"{"version":2,"rules":[{"domain_suffix":["youtube.com"]}]}"#,
        )
        .unwrap();

        let state_with = |enabled: bool, mode: RoutingMode, ids: Vec<&str>| {
            let mut state = api.saved.lock().unwrap().clone();
            state.settings.routing_enabled = enabled;
            state.settings.routing_mode = mode;
            state.settings.active_list_ids = ids.into_iter().map(str::to_owned).collect();
            state
        };

        // 1. Disabled routing logic -> 0 rules, default route is VPN profile.
        let (def, rules) = api
            .build_effective_plan_routes(&state_with(false, RoutingMode::Whitelist, vec!["ru"]))
            .unwrap();
        assert!(matches!(def, RouteTarget::Profile { .. }));
        assert!(rules.is_empty());

        // 2. Whitelist -> default is VPN profile, `ru` routed Direct.
        let (def, rules) = api
            .build_effective_plan_routes(&state_with(
                true,
                RoutingMode::Whitelist,
                vec!["ru", "ru-black-lite"],
            ))
            .unwrap();
        assert!(matches!(def, RouteTarget::Profile { .. }));
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].target, RouteTarget::Direct);
        assert!(rules[0].domain_lists.contains_key("list-ru"));
        assert!(!rules[0].domain_lists.contains_key("list-ru-black-lite"));

        // 3. Blacklist -> default is Direct, `ru-black-lite` routed through VPN profile.
        let (def, rules) = api
            .build_effective_plan_routes(&state_with(
                true,
                RoutingMode::Blacklist,
                vec!["ru", "ru-black-lite"],
            ))
            .unwrap();
        assert_eq!(def, RouteTarget::Direct);
        assert_eq!(rules.len(), 1);
        assert!(matches!(rules[0].target, RouteTarget::Profile { .. }));
        assert!(rules[0].domain_lists.contains_key("list-ru-black-lite"));
        assert!(!rules[0].domain_lists.contains_key("list-ru"));
    }
}
