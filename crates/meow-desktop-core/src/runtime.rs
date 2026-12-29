//! Background actor: owns the meow sidecar process, talks to its loopback API,
//! aggregates live events and coalesces them for the GPUI thread.

use crate::api::{ApiClient, merge_proxies, parse_connections, parse_log, parse_traffic};
use crate::profile::{
    DesktopPaths, ProfileStore, SettingsFile, seed_geodata, validate_profile_yaml,
};
#[cfg(debug_assertions)]
use crate::system_proxy::SimulatedSystemProxyBackend;
use crate::system_proxy::{
    SystemProxyBackend, SystemProxyController, default_system_proxy_backend,
    system_proxy_platform_label,
};
use crate::types::{
    AppSnapshot, Command, ConfigSummary, ConnectionView, ConnectionsBatch, CoreEvent, CorePhase,
    CoreStatus, LogEntry, LogLevel, Notice, NoticeLevel, ProxyEndpoints, ProxyGroup, ProxyNode,
    ProxyPhase, ProxyStatus, RuleView, TrafficState,
};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::{Child, Command as TokioCommand};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::time::Instant;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;

// Large Clash profiles may legitimately take a while to load or fetch
// geodata. Launching is cancellable from the UI, so a generous upper bound is
// safe and avoids aborting a healthy, slow first start.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(180);
const STOP_TIMEOUT: Duration = Duration::from_secs(4);
const TAIL_CAPACITY: usize = 100;

/// A cheap handle for sending commands to the background core.
pub struct DesktopHandle {
    cmd_tx: UnboundedSender<ActorMsg>,
}

/// A sender-only token that can request a clean shutdown without owning the
/// handle (and therefore without triggering `Drop`'s wait). Used by the Unix
/// signal watcher.
#[derive(Clone)]
pub struct ShutdownToken {
    cmd_tx: UnboundedSender<ActorMsg>,
}

impl ShutdownToken {
    pub fn shutdown_blocking(&self, timeout: Duration) -> bool {
        let (ack_tx, ack_rx) = std::sync::mpsc::sync_channel(1);
        if self
            .cmd_tx
            .send(ActorMsg::User(Command::Shutdown(ack_tx)))
            .is_err()
        {
            return true;
        }
        ack_rx.recv_timeout(timeout).is_ok()
    }
}

impl DesktopHandle {
    pub fn send(&self, command: Command) {
        let _ = self.cmd_tx.send(ActorMsg::User(command));
    }

    /// Ask the core to stop its child and wait for the cleanup acknowledgement.
    /// Safe to call more than once; later calls simply time out if the actor
    /// has already exited.
    pub fn shutdown_blocking(&self, timeout: Duration) -> bool {
        self.shutdown_token().shutdown_blocking(timeout)
    }

    pub fn shutdown_token(&self) -> ShutdownToken {
        ShutdownToken {
            cmd_tx: self.cmd_tx.clone(),
        }
    }
}

impl Drop for DesktopHandle {
    fn drop(&mut self) {
        let _ = self.shutdown_blocking(Duration::from_secs(8));
    }
}

pub struct DesktopCore;

impl DesktopCore {
    /// Start the background thread and Tokio runtime. The returned receiver is
    /// consumed by the UI event loop.
    pub fn spawn(paths: DesktopPaths) -> (DesktopHandle, UnboundedReceiver<CoreEvent>) {
        Self::spawn_with_proxy_backend(paths, platform_proxy_backend())
    }

    /// Like [`Self::spawn`], with an explicit system-proxy backend. Used by
    /// tests and embedders that must not touch the real OS network settings.
    pub fn spawn_with_proxy_backend(
        paths: DesktopPaths,
        proxy_backend: Arc<dyn SystemProxyBackend>,
    ) -> (DesktopHandle, UnboundedReceiver<CoreEvent>) {
        let (cmd_tx, cmd_rx) = unbounded_channel::<ActorMsg>();
        let (event_tx, event_rx) = unbounded_channel::<CoreEvent>();
        let thread_event_tx = event_tx.clone();
        let actor_tx = cmd_tx.clone();
        let spawned = std::thread::Builder::new()
            .name("meow-desktop-core".to_string())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(3)
                    .enable_all()
                    .thread_name("meow-core-worker")
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        let _ = thread_event_tx.send(CoreEvent::Notice(Notice {
                            id: 0,
                            level: NoticeLevel::Error,
                            title: "内核无法初始化".to_string(),
                            message: format!("无法创建后台运行时：{error}"),
                        }));
                        return;
                    }
                };
                runtime.block_on(async move {
                    let mut actor =
                        match Actor::new(paths, actor_tx, thread_event_tx.clone(), proxy_backend) {
                            Ok(actor) => actor,
                            Err(error) => {
                                let snapshot = AppSnapshot {
                                    core: CoreStatus {
                                        phase: CorePhase::Faulted,
                                        message: Some(error.clone()),
                                        stderr_tail: Vec::new(),
                                        pid: None,
                                    },
                                    ..Default::default()
                                };
                                let _ =
                                    thread_event_tx.send(CoreEvent::Snapshot(Arc::new(snapshot)));
                                let _ = thread_event_tx.send(CoreEvent::Notice(Notice {
                                    id: 0,
                                    level: NoticeLevel::Error,
                                    title: "初始化失败".to_string(),
                                    message: error,
                                }));
                                return;
                            }
                        };
                    actor.run(cmd_rx).await;
                });
            });
        if let Err(error) = spawned {
            let _ = event_tx.send(CoreEvent::Notice(Notice {
                id: 0,
                level: NoticeLevel::Error,
                title: "内核无法初始化".to_string(),
                message: format!("无法启动后台线程：{error}"),
            }));
        }
        (DesktopHandle { cmd_tx }, event_rx)
    }
}

fn platform_proxy_backend() -> Arc<dyn SystemProxyBackend> {
    #[cfg(debug_assertions)]
    if std::env::var_os("MEOW_DESKTOP_SIMULATE_PROXY").is_some() {
        // Debug-only test hook: lets UI automation exercise the system-proxy
        // state machine without touching the developer's network settings.
        return Arc::new(SimulatedSystemProxyBackend::new());
    }
    default_system_proxy_backend()
}

enum ActorMsg {
    User(Command),
    Traffic(TrafficState),
    Connections(ConnectionsBatch),
    Log(LogEntry),
    LaunchDone(Box<Result<Launched, String>>),
    ActionDone {
        level: NoticeLevel,
        title: String,
        message: String,
        refresh: bool,
    },
}

#[derive(Clone, Deserialize)]
struct ControllerEntry {
    #[allow(dead_code)]
    pid: u32,
    controller: String,
    #[serde(default)]
    secret: Option<String>,
}

struct Launched {
    child: Child,
    api: ApiClient,
    pid: u32,
    instance_dir: PathBuf,
    ready: Arc<AtomicBool>,
}

struct RuntimeData {
    config: ConfigSummary,
    groups: Vec<ProxyGroup>,
    proxies: Vec<ProxyNode>,
    rules: Vec<RuleView>,
    connections: Vec<ConnectionView>,
    memory_bytes: u64,
    traffic: TrafficState,
}

struct Actor {
    paths: DesktopPaths,
    store: ProfileStore,
    settings: SettingsFile,
    snapshot: AppSnapshot,
    child: Option<Child>,
    api: Option<ApiClient>,
    instance_dir: Option<PathBuf>,
    ws_tasks: Vec<tokio::task::JoinHandle<()>>,
    tail: Arc<Mutex<VecDeque<String>>>,
    ready: Arc<AtomicBool>,
    start_task: Option<tokio::task::JoinHandle<()>>,
    start_cancel: Option<Arc<AtomicBool>>,
    proxy_controller: Arc<SystemProxyController>,
    reapply_proxy_after_start: bool,
    pending_start_after_cancel: bool,
    shutdown_started: bool,
    cmd_tx: UnboundedSender<ActorMsg>,
    event_tx: UnboundedSender<CoreEvent>,
    notice_id: u64,
}

impl Actor {
    fn new(
        paths: DesktopPaths,
        cmd_tx: UnboundedSender<ActorMsg>,
        event_tx: UnboundedSender<CoreEvent>,
        proxy_backend: Arc<dyn SystemProxyBackend>,
    ) -> Result<Self, String> {
        let store = ProfileStore::new(&paths.root);
        let mut settings = store.load_settings();
        let profiles = store.ensure_initialized(&mut settings)?;
        // Best effort: a missing bundled directory leaves the kernel's normal
        // download path in place; existing user-managed geodata is preserved.
        let _ = seed_geodata(&paths.core_home());
        let snapshot = AppSnapshot {
            profiles,
            active_profile: settings.active_profile.clone(),
            ..Default::default()
        };
        let proxy_controller = Arc::new(SystemProxyController::new(proxy_backend, &paths.root));
        Ok(Self {
            paths,
            store,
            settings,
            snapshot,
            child: None,
            api: None,
            instance_dir: None,
            ws_tasks: Vec::new(),
            tail: Arc::new(Mutex::new(VecDeque::new())),
            ready: Arc::new(AtomicBool::new(false)),
            start_task: None,
            start_cancel: None,
            proxy_controller,
            reapply_proxy_after_start: false,
            pending_start_after_cancel: false,
            shutdown_started: false,
            cmd_tx,
            event_tx,
            notice_id: 0,
        })
    }

    fn publish_snapshot(&mut self) {
        self.snapshot.revision = self.snapshot.revision.wrapping_add(1);
        let _ = self
            .event_tx
            .send(CoreEvent::Snapshot(Arc::new(self.snapshot.clone())));
    }

    fn notice(&mut self, level: NoticeLevel, title: impl Into<String>, message: impl Into<String>) {
        self.notice_id += 1;
        let _ = self.event_tx.send(CoreEvent::Notice(Notice {
            id: self.notice_id,
            level,
            title: title.into(),
            message: message.into(),
        }));
    }

    async fn run(&mut self, mut cmd_rx: UnboundedReceiver<ActorMsg>) {
        self.recover_proxy_on_startup().await;
        // The kernel is a resident service for the lifetime of the desktop
        // app: it starts automatically and is not stopped by the proxy switch.
        self.start_core();
        let mut ticker = tokio::time::interval(Duration::from_secs(1));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                msg = cmd_rx.recv() => {
                    let Some(msg) = msg else { break; };
                    if let ActorMsg::User(Command::Shutdown(ack)) = msg {
                        self.finish_for_shutdown(&mut cmd_rx).await;
                        let _ = ack.send(());
                        break;
                    }
                    if !self.handle_message(msg).await {
                        break;
                    }
                }
                _ = ticker.tick() => {
                    self.tick().await;
                }
            }
        }
        if let Some(cancel) = self.start_cancel.take() {
            cancel.store(true, Ordering::SeqCst);
        }
        if let Some(task) = self.start_task.take() {
            let _ = task.await;
        }
        if !self.shutdown_started {
            self.shutdown_started = true;
            self.disable_proxy_internal(false).await;
        }
        self.abort_ws();
        self.terminate_child(true).await;
        self.clear_runtime_data();
    }

    async fn handle_message(&mut self, msg: ActorMsg) -> bool {
        match msg {
            ActorMsg::User(command) => self.handle_command(command).await,
            ActorMsg::Traffic(traffic) => {
                self.snapshot.traffic = traffic.clone();
                let _ = self.event_tx.send(CoreEvent::Traffic(traffic));
            }
            ActorMsg::Connections(batch) => {
                self.snapshot.connections = batch.connections.clone();
                self.snapshot.memory_bytes = batch.memory_bytes;
                let _ = self.event_tx.send(CoreEvent::Connections(batch));
            }
            ActorMsg::Log(entry) => {
                let _ = self.event_tx.send(CoreEvent::Log(entry));
            }
            ActorMsg::LaunchDone(result) => {
                self.handle_launch_done(*result).await;
            }
            ActorMsg::ActionDone {
                level,
                title,
                message,
                refresh,
            } => {
                if refresh {
                    self.refresh_runtime(false).await;
                }
                self.notice(level, title, message);
            }
        }
        true
    }

    async fn handle_command(&mut self, command: Command) {
        match command {
            Command::StartCore => self.start_core(),
            Command::StopCore => {
                self.reapply_proxy_after_start = false;
                self.pending_start_after_cancel = false;
                if self.snapshot.proxy.phase != ProxyPhase::Off
                    || self.proxy_controller.has_state_file()
                {
                    self.disable_proxy_internal(false).await;
                }
                self.stop_core(true).await;
            }
            Command::RestartCore => {
                let was_starting = self.snapshot.core.phase == CorePhase::Starting;
                if (self.snapshot.proxy.phase == ProxyPhase::On
                    || self.proxy_controller.has_state_file())
                    && self.disable_proxy_internal(false).await
                {
                    self.reapply_proxy_after_start = true;
                }
                if was_starting {
                    self.pending_start_after_cancel = true;
                    self.stop_core(false).await;
                } else {
                    self.stop_core(false).await;
                    self.start_core();
                }
            }
            Command::EnableProxy => self.enable_proxy().await,
            Command::DisableProxy => {
                self.reapply_proxy_after_start = false;
                self.disable_proxy_internal(true).await;
            }
            Command::ActivateProfile(id) => self.activate_profile(id).await,
            Command::ImportProfile { name, yaml } => self.import_profile(name, yaml),
            Command::DeleteProfile(id) => self.delete_profile(id),
            Command::RestoreLastGood(id) => self.restore_last_good(id).await,
            Command::SelectProxy { group, proxy } => self.select_proxy(group, proxy).await,
            Command::TestDelay { target, group } => self.test_delay(target, group),
            Command::SetMode(mode) => self.set_mode(mode).await,
            Command::CloseConnection(id) => self.close_connection(id).await,
            Command::CloseAllConnections => self.close_all_connections().await,
            Command::Refresh => self.refresh_runtime(true).await,
            Command::Shutdown(_) => {}
        }
    }

    async fn tick(&mut self) {
        let exited = self
            .child
            .as_mut()
            .and_then(|child| child.try_wait().unwrap_or_default());
        if let Some(status) = exited {
            self.child = None;
            self.ready.store(true, Ordering::SeqCst);
            let tail = self.tail_text();
            let mut message = format!("内核进程意外退出（{status}）。");
            if !tail.is_empty() {
                message.push('\n');
                message.push_str(&tail);
            }
            self.enter_faulted("内核已退出", message);
        }
    }

    fn clear_runtime_data(&mut self) {
        self.snapshot.config = None;
        self.snapshot.groups.clear();
        self.snapshot.proxies.clear();
        self.snapshot.rules.clear();
        self.snapshot.connections.clear();
        self.snapshot.traffic = TrafficState::default();
        self.snapshot.memory_bytes = 0;
        self.snapshot.startup_warnings.clear();
    }

    fn abort_ws(&mut self) {
        for task in self.ws_tasks.drain(..) {
            task.abort();
        }
    }

    fn clear_instance_dir(&mut self) {
        if let Some(dir) = self.instance_dir.take() {
            let _ = fs::remove_dir_all(dir);
        }
    }

    fn refresh_profiles(&mut self) {
        self.snapshot.profiles = self.store.list_profiles();
    }

    fn tail_text(&self) -> String {
        self.tail
            .lock()
            .map(|tail| {
                let lines: Vec<&str> = tail.iter().map(String::as_str).collect();
                let start = lines.len().saturating_sub(12);
                lines[start..].join("\n")
            })
            .unwrap_or_default()
    }

    fn enter_faulted(&mut self, title: &str, message: String) {
        self.abort_ws();
        self.api = None;
        self.ready.store(true, Ordering::SeqCst);
        self.clear_instance_dir();
        self.clear_runtime_data();
        let stderr_tail: Vec<String> = self
            .tail
            .lock()
            .map(|tail| tail.iter().cloned().collect())
            .unwrap_or_default();
        self.snapshot.core = CoreStatus {
            phase: CorePhase::Faulted,
            message: Some(message.clone()),
            stderr_tail,
            pid: None,
        };
        self.snapshot.revision = self.snapshot.revision.wrapping_add(1);
        let _ = self
            .event_tx
            .send(CoreEvent::Snapshot(Arc::new(self.snapshot.clone())));
        self.notice(NoticeLevel::Error, title, message);
    }

    async fn terminate_child(&mut self, graceful: bool) {
        let Some(mut child) = self.child.take() else {
            self.clear_instance_dir();
            return;
        };
        #[cfg(unix)]
        if graceful && let Some(pid) = child.id() {
            // SAFETY: kill(2) with a live child pid owned by this process.
            unsafe {
                libc::kill(pid as i32, libc::SIGTERM);
            }
        }
        #[cfg(not(unix))]
        let _ = graceful;
        if !graceful || cfg!(not(unix)) {
            let _ = child.start_kill();
        }
        let waited = tokio::time::timeout(STOP_TIMEOUT, child.wait()).await;
        if waited.is_err() {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
        self.clear_instance_dir();
    }

    async fn recover_proxy_on_startup(&mut self) {
        let controller = self.proxy_controller.clone();
        let result = tokio::task::spawn_blocking(move || controller.recover_stale()).await;
        match result {
            Ok(Ok(Some(outcome))) => {
                self.snapshot.proxy = ProxyStatus::default();
                self.publish_snapshot();
                if outcome.warnings.is_empty() {
                    self.notice(
                        NoticeLevel::Info,
                        "已恢复系统代理",
                        format!(
                            "检测到上次退出时系统代理尚未恢复，已自动还原（{} 个网络服务）。",
                            outcome.restored_services
                        ),
                    );
                } else {
                    self.notice(
                        NoticeLevel::Warning,
                        "系统代理已部分恢复",
                        format!(
                            "已恢复 {} 个网络服务；{}。",
                            outcome.restored_services,
                            outcome.warnings.join("；")
                        ),
                    );
                }
            }
            Ok(Ok(None)) => {}
            Ok(Err(error)) => {
                self.snapshot.proxy = ProxyStatus {
                    phase: ProxyPhase::Error,
                    message: Some(error.clone()),
                    ..Default::default()
                };
                self.publish_snapshot();
                self.notice(NoticeLevel::Error, "系统代理恢复失败", error);
            }
            Err(error) => {
                let message = format!("系统代理恢复任务失败：{error}");
                self.snapshot.proxy = ProxyStatus {
                    phase: ProxyPhase::Error,
                    message: Some(message.clone()),
                    ..Default::default()
                };
                self.publish_snapshot();
                self.notice(NoticeLevel::Error, "系统代理恢复失败", message);
            }
        }
    }

    async fn enable_proxy(&mut self) {
        if matches!(
            self.snapshot.proxy.phase,
            ProxyPhase::Enabling | ProxyPhase::On | ProxyPhase::Disabling
        ) {
            return;
        }
        if self.snapshot.core.phase != CorePhase::Running {
            self.notice(
                NoticeLevel::Warning,
                "内核尚未就绪",
                "请等待内核加载完成后再开启代理。",
            );
            return;
        }
        let Some(config) = self.snapshot.config.as_ref() else {
            self.notice(
                NoticeLevel::Warning,
                "配置尚未载入",
                "内核还没有返回运行配置，请稍后重试。",
            );
            return;
        };
        let endpoints = ProxyEndpoints::from_config(config);
        if endpoints.is_empty() {
            self.notice(
                NoticeLevel::Error,
                "无法开启代理",
                "当前配置没有可用的 HTTP 或 SOCKS 本地监听端口。",
            );
            return;
        }
        let summary = endpoint_summary(&endpoints);
        self.snapshot.proxy = ProxyStatus {
            phase: ProxyPhase::Enabling,
            message: Some(format!(
                "正在写入 {} 系统代理…",
                system_proxy_platform_label()
            )),
            endpoints: endpoints.clone(),
            services: Vec::new(),
            warnings: Vec::new(),
        };
        self.publish_snapshot();
        let controller = self.proxy_controller.clone();
        let requested = endpoints.clone();
        let result = tokio::task::spawn_blocking(move || controller.enable(&requested)).await;
        match result {
            Ok(Ok(outcome)) => {
                let warnings = outcome.warnings.clone();
                self.snapshot.proxy = ProxyStatus {
                    phase: ProxyPhase::On,
                    message: None,
                    endpoints,
                    services: outcome.services.clone(),
                    warnings: warnings.clone(),
                };
                self.publish_snapshot();
                self.notice(
                    NoticeLevel::Success,
                    "代理已生效",
                    format!(
                        "已开启 {} 系统代理：{summary}，接管 {} 个网络服务。内核继续在后台运行。",
                        system_proxy_platform_label(),
                        outcome.services.len()
                    ),
                );
                if !warnings.is_empty() {
                    self.notice(NoticeLevel::Warning, "系统代理提示", warnings.join("\n"));
                }
            }
            Ok(Err(error)) => {
                self.snapshot.proxy = ProxyStatus {
                    phase: ProxyPhase::Error,
                    message: Some(error.clone()),
                    ..Default::default()
                };
                self.publish_snapshot();
                self.notice(NoticeLevel::Error, "开启代理失败", error);
            }
            Err(error) => {
                let message = format!("系统代理写入任务失败：{error}");
                self.snapshot.proxy = ProxyStatus {
                    phase: ProxyPhase::Error,
                    message: Some(message.clone()),
                    ..Default::default()
                };
                self.publish_snapshot();
                self.notice(NoticeLevel::Error, "开启代理失败", message);
            }
        }
    }

    /// Returns `true` when the system proxy is guaranteed to be off (or was
    /// already off). On failure the phase is set to `Error` and the persisted
    /// recovery snapshot is kept for a retry.
    async fn disable_proxy_internal(&mut self, notify: bool) -> bool {
        let had_state = self.proxy_controller.has_state_file();
        if self.snapshot.proxy.phase == ProxyPhase::Off && !had_state {
            return true;
        }
        let previous = self.snapshot.proxy.clone();
        self.snapshot.proxy = ProxyStatus {
            phase: ProxyPhase::Disabling,
            message: Some("正在恢复原系统代理设置…".to_string()),
            endpoints: previous.endpoints.clone(),
            services: previous.services.clone(),
            warnings: previous.warnings.clone(),
        };
        self.publish_snapshot();
        let controller = self.proxy_controller.clone();
        let result = tokio::task::spawn_blocking(move || controller.disable()).await;
        match result {
            Ok(Ok(outcome)) => {
                let (restored, warnings) = outcome
                    .map(|outcome| (outcome.restored_services, outcome.warnings))
                    .unwrap_or((0, Vec::new()));
                self.snapshot.proxy = ProxyStatus::default();
                self.publish_snapshot();
                if notify {
                    if warnings.is_empty() {
                        self.notice(
                            NoticeLevel::Success,
                            "已关闭代理",
                            format!(
                                "{} 系统代理已恢复为开启前的设置（{restored} 个网络服务）；内核仍在运行，代理组与节点仍可查看和切换。",
                                system_proxy_platform_label()
                            ),
                        );
                    } else {
                        self.notice(
                            NoticeLevel::Warning,
                            "已关闭代理",
                            format!(
                                "已恢复 {restored} 个网络服务；{}。内核仍在运行。",
                                warnings.join("；")
                            ),
                        );
                    }
                }
                true
            }
            Ok(Err(error)) => {
                self.snapshot.proxy = ProxyStatus {
                    phase: ProxyPhase::Error,
                    message: Some(error.clone()),
                    endpoints: previous.endpoints,
                    services: previous.services,
                    warnings: previous.warnings,
                };
                self.publish_snapshot();
                if notify {
                    self.notice(NoticeLevel::Error, "关闭代理失败", error);
                }
                false
            }
            Err(error) => {
                let message = format!("系统代理恢复任务失败：{error}");
                self.snapshot.proxy = ProxyStatus {
                    phase: ProxyPhase::Error,
                    message: Some(message.clone()),
                    endpoints: previous.endpoints,
                    services: previous.services,
                    warnings: previous.warnings,
                };
                self.publish_snapshot();
                if notify {
                    self.notice(NoticeLevel::Error, "关闭代理失败", message);
                }
                false
            }
        }
    }

    async fn finish_for_shutdown(&mut self, cmd_rx: &mut UnboundedReceiver<ActorMsg>) {
        self.shutdown_started = true;
        self.reapply_proxy_after_start = false;
        self.pending_start_after_cancel = false;
        // Restore the user's system proxy before stopping the kernel so no
        // service is left pointing at a dead local port.
        if self.snapshot.proxy.phase != ProxyPhase::Off || self.proxy_controller.has_state_file() {
            self.disable_proxy_internal(false).await;
        }
        if self.start_task.is_some() || self.snapshot.core.phase == CorePhase::Starting {
            if let Some(cancel) = &self.start_cancel {
                cancel.store(true, Ordering::SeqCst);
            }
            self.snapshot.core = CoreStatus {
                phase: CorePhase::Stopping,
                message: Some("正在取消启动…".to_string()),
                stderr_tail: Vec::new(),
                pid: None,
            };
            if let Some(task) = self.start_task.take() {
                let _ = task.await;
            }
            // The launch task always reports its outcome before finishing.
            // Consume it here so a child that won the cancellation race is
            // still reaped before the process exits.
            while let Ok(msg) = cmd_rx.try_recv() {
                if let ActorMsg::LaunchDone(result) = msg {
                    self.handle_launch_done(*result).await;
                }
            }
            self.start_cancel = None;
        }
        self.stop_core(false).await;
    }

    fn complete_cancel_stopped(&mut self, notify: bool) {
        self.abort_ws();
        self.api = None;
        self.ready.store(true, Ordering::SeqCst);
        self.clear_runtime_data();
        self.snapshot.core = CoreStatus::default();
        self.publish_snapshot();
        if std::mem::take(&mut self.pending_start_after_cancel) {
            self.start_core();
            return;
        }
        if notify {
            self.notice(
                NoticeLevel::Info,
                "启动已取消",
                "内核没有开始运行，临时进程已清理。",
            );
        }
    }

    async fn handle_launch_done(&mut self, result: Result<Launched, String>) {
        self.start_task = None;
        self.start_cancel = None;
        match result {
            Ok(launched) => {
                if self.snapshot.core.phase != CorePhase::Starting {
                    // The user cancelled just as the controller became ready.
                    self.child = Some(launched.child);
                    self.instance_dir = Some(launched.instance_dir);
                    self.ready.store(true, Ordering::SeqCst);
                    self.terminate_child(false).await;
                    if self.snapshot.core.phase == CorePhase::Stopping {
                        self.complete_cancel_stopped(true);
                    }
                    return;
                }
                self.child = Some(launched.child);
                self.api = Some(launched.api.clone());
                self.instance_dir = Some(launched.instance_dir);
                match fetch_runtime(&launched.api).await {
                    Ok(data) => {
                        self.apply_runtime(data);
                        self.snapshot.core = CoreStatus {
                            phase: CorePhase::Running,
                            message: None,
                            stderr_tail: Vec::new(),
                            pid: Some(launched.pid),
                        };
                        launched.ready.store(true, Ordering::SeqCst);
                        let warnings: Vec<String> = self
                            .tail
                            .lock()
                            .map(|tail| {
                                tail.iter()
                                    .filter(|line| {
                                        line.contains("listener '") && line.contains("failed")
                                    })
                                    .cloned()
                                    .collect()
                            })
                            .unwrap_or_default();
                        self.snapshot.startup_warnings = warnings.clone();
                        self.publish_snapshot();
                        self.spawn_ws_tasks(&launched.api);
                        let active_id = self.settings.active_profile.clone();
                        let profile_name = self
                            .snapshot
                            .active_profile()
                            .map(|profile| profile.name.clone())
                            .unwrap_or_else(|| "当前配置".to_string());
                        if let Some(active_id) = active_id {
                            if let Err(error) = self.store.remember_last_good(&active_id) {
                                self.notice(NoticeLevel::Warning, "可用配置备份失败", error);
                            } else {
                                self.refresh_profiles();
                                self.publish_snapshot();
                            }
                        }
                        self.notice(
                            NoticeLevel::Success,
                            "已启动",
                            format!("「{profile_name}」已开始运行。"),
                        );
                        if !warnings.is_empty() {
                            self.notice(
                                NoticeLevel::Warning,
                                "部分代理端口未能监听",
                                format!(
                                    "{}\n请更换配置中的端口，或关闭占用该端口的程序后重新启动代理。",
                                    warnings.join("\n")
                                ),
                            );
                        }
                        if std::mem::take(&mut self.reapply_proxy_after_start) {
                            self.enable_proxy().await;
                        }
                    }
                    Err(error) => {
                        self.terminate_child(false).await;
                        self.enter_faulted("启动失败", format!("读取内核状态失败：{error}"));
                    }
                }
            }
            Err(error) => match self.snapshot.core.phase {
                CorePhase::Starting => self.enter_faulted("启动失败", error),
                CorePhase::Stopping => self.complete_cancel_stopped(true),
                _ => {}
            },
        }
    }

    async fn stop_core(&mut self, notify: bool) {
        if self.snapshot.core.phase == CorePhase::Stopping {
            return;
        }
        if self.snapshot.core.phase == CorePhase::Starting {
            if let Some(cancel) = &self.start_cancel {
                cancel.store(true, Ordering::SeqCst);
            }
            self.snapshot.core = CoreStatus {
                phase: CorePhase::Stopping,
                message: Some("正在取消启动…".to_string()),
                stderr_tail: Vec::new(),
                pid: None,
            };
            self.publish_snapshot();
            return;
        }
        let had_child = self.child.is_some() || self.api.is_some();
        if had_child {
            self.snapshot.core = CoreStatus {
                phase: CorePhase::Stopping,
                message: Some("正在停止内核…".to_string()),
                stderr_tail: Vec::new(),
                pid: self.child.as_ref().and_then(|child| child.id()),
            };
            self.publish_snapshot();
        }
        self.abort_ws();
        self.ready.store(true, Ordering::SeqCst);
        self.terminate_child(true).await;
        self.api = None;
        self.clear_runtime_data();
        self.snapshot.core = CoreStatus::default();
        self.publish_snapshot();
        if had_child && notify {
            self.notice(NoticeLevel::Info, "已停止", "代理内核已安全停止。");
        }
    }

    fn start_core(&mut self) {
        if matches!(
            self.snapshot.core.phase,
            CorePhase::Starting | CorePhase::Running | CorePhase::Stopping
        ) {
            return;
        }
        self.tail = Arc::new(Mutex::new(VecDeque::new()));
        self.ready = Arc::new(AtomicBool::new(false));
        let Some(active_id) = self.settings.active_profile.clone() else {
            self.enter_faulted("启动失败", "没有可用的配置档案。".to_string());
            return;
        };
        let Some(profile) = self
            .snapshot
            .profiles
            .iter()
            .find(|profile| profile.id == active_id)
            .cloned()
        else {
            self.enter_faulted("启动失败", "当前配置档案不存在。".to_string());
            return;
        };
        let yaml = match self.store.load_yaml(&active_id) {
            Ok(yaml) => yaml,
            Err(error) => {
                self.enter_faulted("启动失败", error);
                return;
            }
        };
        if let Err(error) = validate_profile_yaml(&yaml) {
            self.enter_faulted("配置校验失败", error);
            return;
        }
        let profile_path = match self.store.profile_path(&active_id) {
            Ok(path) => path,
            Err(error) => {
                self.enter_faulted("启动失败", error);
                return;
            }
        };

        self.snapshot.core = CoreStatus {
            phase: CorePhase::Starting,
            message: Some(format!("正在启动「{}」…", profile.name)),
            stderr_tail: Vec::new(),
            pid: None,
        };
        self.publish_snapshot();

        let secret = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let ready = Arc::new(AtomicBool::new(false));
        let tail = Arc::new(Mutex::new(VecDeque::new()));
        self.ready = ready.clone();
        self.tail = tail.clone();

        let cancel = Arc::new(AtomicBool::new(false));
        self.start_cancel = Some(cancel.clone());
        let paths = self.paths.clone();
        let profile_path_for_task = profile_path.clone();
        let secret_for_task = secret.clone();
        let ready_for_task = ready.clone();
        let tail_for_task = tail.clone();
        let cmd_tx = self.cmd_tx.clone();
        let cancel_for_task = cancel.clone();
        let task = tokio::spawn(async move {
            let result = launch_process(
                &paths,
                &profile_path_for_task,
                &secret_for_task,
                ready_for_task,
                tail_for_task,
                cmd_tx.clone(),
                cancel_for_task.clone(),
            )
            .await;
            // If cancellation raced with readiness, reap the child here so a
            // stale LaunchDone can never leave a process behind.
            let result = if cancel_for_task.load(Ordering::SeqCst) {
                if let Ok(mut launched) = result {
                    let _ = launched.child.kill().await;
                    let _ = launched.child.wait().await;
                    let _ = fs::remove_dir_all(&launched.instance_dir);
                }
                Err("已取消启动".to_string())
            } else {
                result
            };
            let _ = cmd_tx.send(ActorMsg::LaunchDone(Box::new(result)));
        });
        self.start_task = Some(task);
    }

    fn apply_runtime(&mut self, data: RuntimeData) {
        let previous = self.snapshot.traffic.clone();
        self.snapshot.config = Some(data.config);
        self.snapshot.groups = data.groups;
        self.snapshot.proxies = data.proxies;
        self.snapshot.rules = data.rules;
        self.snapshot.connections = data.connections;
        self.snapshot.memory_bytes = data.memory_bytes;
        self.snapshot.traffic = TrafficState {
            up: previous.up,
            down: previous.down,
            up_total: data.traffic.up_total,
            down_total: data.traffic.down_total,
        };
    }

    fn spawn_ws_tasks(&mut self, api: &ApiClient) {
        self.abort_ws();
        for kind in [WsKind::Traffic, WsKind::Connections, WsKind::Logs] {
            let api = api.clone();
            let tx = self.cmd_tx.clone();
            self.ws_tasks.push(tokio::spawn(async move {
                ws_supervisor(kind, api, tx).await;
            }));
        }
    }

    async fn refresh_runtime(&mut self, report_errors: bool) {
        let Some(api) = self.api.clone() else {
            self.publish_snapshot();
            return;
        };
        match fetch_runtime(&api).await {
            Ok(data) => {
                self.apply_runtime(data);
                self.publish_snapshot();
            }
            Err(error) => {
                if report_errors {
                    self.notice(NoticeLevel::Warning, "刷新失败", error.to_string());
                }
            }
        }
    }

    async fn activate_profile(&mut self, id: String) {
        let Some(profile) = self
            .snapshot
            .profiles
            .iter()
            .find(|profile| profile.id == id)
            .cloned()
        else {
            self.notice(NoticeLevel::Error, "切换失败", "配置档案不存在。");
            return;
        };
        let previous_phase = self.snapshot.core.phase;
        if previous_phase == CorePhase::Stopping {
            self.notice(
                NoticeLevel::Warning,
                "暂时无法切换",
                "内核正在停止或重新加载，请稍后重试。",
            );
            return;
        }
        let was_running = matches!(previous_phase, CorePhase::Running | CorePhase::Starting);
        let proxy_was_on = self.snapshot.proxy.phase == ProxyPhase::On;
        if matches!(
            self.snapshot.proxy.phase,
            ProxyPhase::On | ProxyPhase::Error
        ) || self.proxy_controller.has_state_file()
        {
            if !self.disable_proxy_internal(false).await {
                self.notice(
                    NoticeLevel::Warning,
                    "切换配置已取消",
                    "系统代理尚未恢复为原设置；为避免系统流量指向失效端口，请先解决代理恢复问题再切换配置。",
                );
                return;
            }
            if proxy_was_on {
                self.reapply_proxy_after_start = true;
            }
        }
        if was_running {
            self.stop_core(false).await;
            if previous_phase == CorePhase::Starting {
                self.pending_start_after_cancel = true;
            }
        }
        self.settings.active_profile = Some(id.clone());
        if let Err(error) = self.store.save_settings(&self.settings) {
            self.notice(NoticeLevel::Error, "切换失败", error);
            return;
        }
        self.snapshot.active_profile = Some(id);
        self.publish_snapshot();
        self.notice(
            NoticeLevel::Success,
            "已切换配置",
            format!("当前配置：{}", profile.name),
        );
        if was_running && previous_phase != CorePhase::Starting {
            self.start_core();
        } else if !was_running {
            // Kernel is a resident service: switching profile while it is
            // stopped/faulted should bring it back up with the new profile.
            self.start_core();
        }
    }

    fn import_profile(&mut self, name: String, yaml: String) {
        match self.store.import_profile(&name, &yaml) {
            Ok(summary) => {
                self.refresh_profiles();
                self.publish_snapshot();
                self.notice(
                    NoticeLevel::Success,
                    "已导入配置",
                    format!("「{}」已保存，点击“使用此配置”切换。", summary.name),
                );
            }
            Err(error) => self.notice(NoticeLevel::Error, "导入失败", error),
        }
    }

    fn delete_profile(&mut self, id: String) {
        if self.settings.active_profile.as_deref() == Some(id.as_str()) {
            self.notice(
                NoticeLevel::Warning,
                "无法删除",
                "当前正在使用的配置不能删除，请先切换到其他配置。",
            );
            return;
        }
        let Some(profile) = self
            .snapshot
            .profiles
            .iter()
            .find(|profile| profile.id == id)
            .cloned()
        else {
            self.notice(NoticeLevel::Error, "删除失败", "配置档案不存在。");
            return;
        };
        match self.store.delete_profile(&id) {
            Ok(()) => {
                self.refresh_profiles();
                self.publish_snapshot();
                self.notice(
                    NoticeLevel::Success,
                    "已删除配置",
                    format!("「{}」已删除。", profile.name),
                );
            }
            Err(error) => self.notice(NoticeLevel::Error, "删除失败", error),
        }
    }

    async fn restore_last_good(&mut self, id: String) {
        let Some(profile) = self
            .snapshot
            .profiles
            .iter()
            .find(|profile| profile.id == id)
            .cloned()
        else {
            self.notice(NoticeLevel::Error, "恢复失败", "配置档案不存在。");
            return;
        };
        let previous_phase = self.snapshot.core.phase;
        let active_same = self.settings.active_profile.as_deref() == Some(id.as_str());
        let was_running = matches!(previous_phase, CorePhase::Running | CorePhase::Starting);
        let affects_running = active_same && was_running;
        let proxy_was_on = self.snapshot.proxy.phase == ProxyPhase::On;
        if active_same
            && (matches!(
                self.snapshot.proxy.phase,
                ProxyPhase::On | ProxyPhase::Error
            ) || self.proxy_controller.has_state_file())
        {
            if !self.disable_proxy_internal(false).await {
                self.notice(
                    NoticeLevel::Warning,
                    "恢复配置已取消",
                    "系统代理尚未恢复为原设置；请先解决代理恢复问题再恢复配置。",
                );
                return;
            }
            if proxy_was_on {
                self.reapply_proxy_after_start = true;
            }
        }
        if affects_running {
            self.stop_core(false).await;
            if previous_phase == CorePhase::Starting {
                self.pending_start_after_cancel = true;
            }
        }
        match self.store.restore_last_good(&id) {
            Ok(true) => {
                self.refresh_profiles();
                self.publish_snapshot();
                self.notice(
                    NoticeLevel::Success,
                    "已恢复上次可用配置",
                    format!("「{}」已回退到最近一次成功启动的内容。", profile.name),
                );
                if active_same && previous_phase != CorePhase::Starting {
                    self.start_core();
                }
            }
            Ok(false) => self.notice(
                NoticeLevel::Warning,
                "没有可恢复的备份",
                "请先成功启动一次该配置，内核就绪后会自动保留 last-good。",
            ),
            Err(error) => self.notice(NoticeLevel::Error, "恢复失败", error),
        }
    }

    async fn select_proxy(&mut self, group: String, proxy: String) {
        let Some(api) = self.api.clone() else {
            self.notice(
                NoticeLevel::Warning,
                "内核尚未就绪",
                "请等待内核加载完成后再试。",
            );
            return;
        };
        match api.select_proxy(&group, &proxy).await {
            Ok(()) => {
                self.refresh_runtime(false).await;
                self.notice(
                    NoticeLevel::Success,
                    "已切换节点",
                    format!("{group} → {proxy}"),
                );
            }
            Err(error) => self.notice(NoticeLevel::Error, "切换节点失败", error.to_string()),
        }
    }

    fn test_delay(&mut self, target: String, group: bool) {
        let Some(api) = self.api.clone() else {
            self.notice(
                NoticeLevel::Warning,
                "内核尚未就绪",
                "请等待内核加载完成后再试。",
            );
            return;
        };
        let tx = self.cmd_tx.clone();
        tokio::spawn(async move {
            let message = match api.test_delay(&target, group).await {
                Ok(value) => {
                    let count = value.as_object().map(|map| map.len()).unwrap_or(1).max(1);
                    ActorMsg::ActionDone {
                        level: NoticeLevel::Success,
                        title: "延迟测试完成".to_string(),
                        message: format!("已测试 {target}（{count} 项），结果已刷新。"),
                        refresh: true,
                    }
                }
                Err(error) => ActorMsg::ActionDone {
                    level: NoticeLevel::Warning,
                    title: "延迟测试未完成".to_string(),
                    message: format!("{target}：{error}"),
                    refresh: true,
                },
            };
            let _ = tx.send(message);
        });
    }

    async fn set_mode(&mut self, mode: String) {
        let mode = mode.to_ascii_lowercase();
        if !matches!(mode.as_str(), "rule" | "global" | "direct") {
            self.notice(
                NoticeLevel::Error,
                "模式无效",
                "只支持 rule、global、direct。",
            );
            return;
        }
        let Some(api) = self.api.clone() else {
            self.notice(
                NoticeLevel::Warning,
                "内核尚未就绪",
                "请等待内核加载完成后再试。",
            );
            return;
        };
        match api.set_mode(&mode).await {
            Ok(()) => {
                self.refresh_runtime(false).await;
                self.notice(
                    NoticeLevel::Success,
                    "模式已切换",
                    format!("当前模式：{}", mode_label(&mode)),
                );
            }
            Err(error) => self.notice(NoticeLevel::Error, "切换模式失败", error.to_string()),
        }
    }

    async fn close_connection(&mut self, id: String) {
        let Some(api) = self.api.clone() else {
            return;
        };
        match api.close_connection(&id).await {
            Ok(()) => self.refresh_runtime(false).await,
            Err(error) => self.notice(NoticeLevel::Error, "关闭连接失败", error.to_string()),
        }
    }

    async fn close_all_connections(&mut self) {
        let Some(api) = self.api.clone() else {
            self.notice(
                NoticeLevel::Warning,
                "内核尚未就绪",
                "请等待内核加载完成后再试。",
            );
            return;
        };
        match api.close_all_connections().await {
            Ok(()) => {
                self.refresh_runtime(false).await;
                self.notice(
                    NoticeLevel::Success,
                    "已关闭全部连接",
                    "所有活动连接已关闭。",
                );
            }
            Err(error) => self.notice(NoticeLevel::Error, "关闭连接失败", error.to_string()),
        }
    }
}

async fn fetch_runtime(api: &ApiClient) -> Result<RuntimeData, crate::api::ApiError> {
    let (config, proxies, rules, connections, providers) = tokio::join!(
        api.configs(),
        api.proxies(),
        api.rules(),
        api.connections(),
        api.providers()
    );
    let config = config?;
    let mut proxies = proxies?;
    if let Ok(extra) = providers {
        merge_proxies(&mut proxies, extra);
    }
    let groups = groups_from_nodes(&proxies);
    let rules = rules?;
    let connections = connections?;
    Ok(RuntimeData {
        config,
        groups,
        proxies,
        rules,
        connections: connections.connections,
        memory_bytes: connections.memory_bytes,
        traffic: connections.traffic,
    })
}

fn groups_from_nodes(proxies: &[ProxyNode]) -> Vec<ProxyGroup> {
    let mut groups: Vec<ProxyGroup> = proxies
        .iter()
        .filter_map(|node| {
            let all = node.all.as_ref()?;
            Some(ProxyGroup {
                name: node.name.clone(),
                kind: node.kind.clone(),
                now: node.now.clone().unwrap_or_default(),
                all: all.clone(),
                alive: node.alive,
                delay: node.delay,
                fixed: node.fixed.clone(),
                hidden: node.hidden,
                test_url: node.test_url.clone(),
            })
        })
        .collect();
    groups.sort_by(|a, b| {
        let a_global = a.name.eq_ignore_ascii_case("GLOBAL");
        let b_global = b.name.eq_ignore_ascii_case("GLOBAL");
        a_global.cmp(&b_global).then_with(|| a.name.cmp(&b.name))
    });
    groups
}

pub fn mode_label(mode: &str) -> &str {
    match mode {
        "rule" => "规则",
        "global" => "全局",
        "direct" => "直连",
        other => other,
    }
}

fn endpoint_summary(endpoints: &ProxyEndpoints) -> String {
    let mut parts = Vec::new();
    if let Some(port) = endpoints.http {
        parts.push(format!("HTTP/HTTPS 127.0.0.1:{port}"));
    }
    if let Some(port) = endpoints.socks {
        parts.push(format!("SOCKS 127.0.0.1:{port}"));
    }
    parts.join(" · ")
}

#[derive(Clone, Copy)]
enum WsKind {
    Traffic,
    Connections,
    Logs,
}

async fn launch_process(
    paths: &DesktopPaths,
    profile_path: &Path,
    secret: &str,
    ready: Arc<AtomicBool>,
    tail: Arc<Mutex<VecDeque<String>>>,
    cmd_tx: UnboundedSender<ActorMsg>,
    cancel: Arc<AtomicBool>,
) -> Result<Launched, String> {
    let runtime_root = paths.runtime_root();
    create_private_dir(&runtime_root)
        .map_err(|error| format!("无法创建运行时目录 {}：{error}", runtime_root.display()))?;
    let instance_dir = runtime_root.join(format!(
        "instance-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    create_private_dir(&instance_dir)
        .map_err(|error| format!("无法创建实例目录 {}：{error}", instance_dir.display()))?;
    let secret_path = instance_dir.join("secret");
    if let Err(error) = write_private_file(&secret_path, secret.as_bytes()) {
        let _ = fs::remove_dir_all(&instance_dir);
        return Err(format!("无法写入临时鉴权文件：{error}"));
    }

    let mut command = TokioCommand::new(&paths.core_binary);
    command
        .arg("-d")
        .arg(paths.core_home())
        .arg("-f")
        .arg(profile_path)
        .arg("--ext-ctl")
        .arg("127.0.0.1:0")
        .arg("--secret-file")
        .arg(&secret_path)
        .arg("--no-external-plugins")
        .env("MEOW_RUNTIME_DIR", &instance_dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            let _ = fs::remove_dir_all(&instance_dir);
            return Err(format!(
                "无法启动内核 {}：{error}",
                paths.core_binary.display()
            ));
        }
    };
    let pid = child.id().unwrap_or_default();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    if let Some(stdout) = stdout {
        let tail = tail.clone();
        let ready = ready.clone();
        let tx = cmd_tx.clone();
        let secret = secret.to_string();
        tokio::spawn(async move {
            pump_reader(stdout, "stdout", tail, ready, tx, secret, LogLevel::Info).await;
        });
    }
    if let Some(stderr) = stderr {
        let tail = tail.clone();
        let ready = ready.clone();
        let tx = cmd_tx.clone();
        let secret = secret.to_string();
        tokio::spawn(async move {
            pump_reader(stderr, "stderr", tail, ready, tx, secret, LogLevel::Warning).await;
        });
    }

    let deadline = Instant::now() + STARTUP_TIMEOUT;
    let mut api: Option<ApiClient> = None;
    loop {
        if cancel.load(Ordering::SeqCst) {
            kill_child(&mut child).await;
            let _ = fs::remove_dir_all(&instance_dir);
            return Err("已取消启动".to_string());
        }
        if api.is_none()
            && let Some(entry) = read_controller_entry(&instance_dir, pid)
        {
            let entry_secret = entry.secret.unwrap_or_else(|| secret.to_string());
            match ApiClient::new(&entry.controller, &entry_secret) {
                Ok(client) => api = Some(client),
                Err(error) => {
                    kill_child(&mut child).await;
                    let _ = fs::remove_dir_all(&instance_dir);
                    return Err(format!("无法创建本地 API 客户端：{error}"));
                }
            }
        }
        if let Some(client) = &api
            && client.version().await.is_ok()
        {
            if cancel.load(Ordering::SeqCst) {
                kill_child(&mut child).await;
                let _ = fs::remove_dir_all(&instance_dir);
                return Err("已取消启动".to_string());
            }
            ready.store(true, Ordering::SeqCst);
            return Ok(Launched {
                child,
                api: client.clone(),
                pid,
                instance_dir,
                ready,
            });
        }
        if let Ok(Some(status)) = child.try_wait() {
            let lines = tail_lines(&tail);
            let _ = fs::remove_dir_all(&instance_dir);
            let mut message = format!("内核在就绪前退出（{status}）。");
            if !lines.is_empty() {
                message.push('\n');
                message.push_str(&lines);
            }
            return Err(message);
        }
        if Instant::now() >= deadline {
            kill_child(&mut child).await;
            let lines = tail_lines(&tail);
            let _ = fs::remove_dir_all(&instance_dir);
            let mut message = format!("内核启动超时（{} 秒）。", STARTUP_TIMEOUT.as_secs());
            if !lines.is_empty() {
                message.push('\n');
                message.push_str(&lines);
            }
            return Err(message);
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
}

async fn kill_child(child: &mut Child) {
    let _ = child.kill().await;
    let _ = child.wait().await;
}

fn read_controller_entry(instance_dir: &Path, pid: u32) -> Option<ControllerEntry> {
    let path = instance_dir.join(format!("{pid}.json"));
    let text = fs::read_to_string(path).ok()?;
    let entry: ControllerEntry = serde_json::from_str(&text).ok()?;
    if entry.controller.is_empty() {
        return None;
    }
    Some(entry)
}

fn tail_lines(tail: &Arc<Mutex<VecDeque<String>>>) -> String {
    tail.lock()
        .map(|tail| {
            let lines: Vec<&str> = tail.iter().map(String::as_str).collect();
            let start = lines.len().saturating_sub(12);
            lines[start..].join("\n")
        })
        .unwrap_or_default()
}

fn redact(message: &str, secret: &str) -> String {
    if secret.is_empty() {
        return message.to_string();
    }
    message.replace(secret, "••••••")
}

async fn pump_reader<R: AsyncRead + Unpin>(
    reader: R,
    source: &'static str,
    tail: Arc<Mutex<VecDeque<String>>>,
    ready: Arc<AtomicBool>,
    tx: UnboundedSender<ActorMsg>,
    secret: String,
    level: LogLevel,
) {
    let mut lines = BufReader::new(reader).lines();
    while let Ok(Some(raw)) = lines.next_line().await {
        let line = redact(&raw, &secret);
        if let Ok(mut tail) = tail.lock() {
            if tail.len() >= TAIL_CAPACITY {
                tail.pop_front();
            }
            tail.push_back(line.clone());
        }
        if !ready.load(Ordering::Relaxed) {
            let _ = tx.send(ActorMsg::Log(LogEntry {
                time: {
                    let now = time::OffsetDateTime::now_utc();
                    format!("{:02}:{:02}:{:02}", now.hour(), now.minute(), now.second())
                },
                level,
                source: source.to_string(),
                message: line,
            }));
        }
    }
}

async fn ws_supervisor(kind: WsKind, api: ApiClient, tx: UnboundedSender<ActorMsg>) {
    let mut backoff = Duration::from_millis(400);
    loop {
        let path = match kind {
            WsKind::Traffic => "/traffic",
            WsKind::Connections => "/connections?interval=1000",
            WsKind::Logs => "/logs?level=info",
        };
        let result = run_ws(kind, &api.ws_url(path), api.secret(), &tx).await;
        if result.is_ok() {
            backoff = Duration::from_millis(400);
            tokio::time::sleep(Duration::from_millis(300)).await;
        } else {
            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(Duration::from_secs(5));
        }
    }
}

async fn run_ws(
    kind: WsKind,
    url: &str,
    secret: &str,
    tx: &UnboundedSender<ActorMsg>,
) -> Result<(), String> {
    let mut request = url
        .into_client_request()
        .map_err(|error| error.to_string())?;
    let bearer =
        HeaderValue::from_str(&format!("Bearer {secret}")).map_err(|error| error.to_string())?;
    request.headers_mut().insert("Authorization", bearer);
    let (mut socket, _) = connect_async(request)
        .await
        .map_err(|error| error.to_string())?;
    while let Some(frame) = socket.next().await {
        let frame = frame.map_err(|error| error.to_string())?;
        match frame {
            Message::Text(text) => {
                let Ok(value) = serde_json::from_str::<serde_json::Value>(text.as_ref()) else {
                    continue;
                };
                match kind {
                    WsKind::Traffic => {
                        let _ = tx.send(ActorMsg::Traffic(parse_traffic(&value)));
                    }
                    WsKind::Connections => {
                        let data = parse_connections(&value);
                        let _ = tx.send(ActorMsg::Connections(ConnectionsBatch {
                            connections: data.connections,
                            memory_bytes: data.memory_bytes,
                        }));
                    }
                    WsKind::Logs => {
                        let mut entry = parse_log(&value);
                        entry.message = redact(&entry.message, secret);
                        let _ = tx.send(ActorMsg::Log(entry));
                    }
                }
            }
            Message::Ping(payload) => {
                let _ = socket.send(Message::Pong(payload)).await;
            }
            Message::Close(_) => break,
            _ => {}
        }
    }
    Ok(())
}

fn create_private_dir(path: &Path) -> std::io::Result<()> {
    fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn write_private_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut options = OpenOptions::new();
    options.create(true).truncate(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_secret_material() {
        assert_eq!(redact("token abc123 here", "abc123"), "token •••••• here");
        assert_eq!(redact("nothing", ""), "nothing");
    }
}
