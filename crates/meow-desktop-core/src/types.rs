//! Public, GPUI-independent domain types exchanged between the desktop core and
//! the user interface. Everything here is plain serialisable data.

use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Commands sent from the UI to the background core.
#[derive(Debug)]
pub enum Command {
    StartCore,
    StopCore,
    RestartCore,
    /// Turn the macOS system proxy on, pointing at the running kernel's
    /// local listener ports. Does not stop or restart the kernel.
    EnableProxy,
    /// Restore the macOS system proxy settings captured before enabling.
    DisableProxy,
    /// Switch the active profile. Restarts a running kernel to apply it.
    ActivateProfile(String),
    /// Validate and store a YAML profile without starting it.
    ImportProfile {
        name: String,
        yaml: String,
    },
    /// Delete a non-active profile.
    DeleteProfile(String),
    /// Restore the profile from its last successful startup backup.
    RestoreLastGood(String),
    /// Pick `proxy` in selector group `group`.
    SelectProxy {
        group: String,
        proxy: String,
    },
    /// Run a latency probe for one proxy, or for all members of a group.
    TestDelay {
        target: String,
        group: bool,
    },
    /// Runtime routing mode: `rule`, `global` or `direct`.
    SetMode(String),
    CloseConnection(String),
    CloseAllConnections,
    Refresh,
    /// Internal: stops the core and signals the waiter after cleanup.
    Shutdown(std::sync::mpsc::SyncSender<()>),
}

/// Events pushed from the background core to the UI.
pub enum CoreEvent {
    /// A complete structural snapshot. High-frequency data (traffic, live
    /// connections, logs) arrives via the dedicated events below.
    Snapshot(Arc<AppSnapshot>),
    Traffic(TrafficState),
    Connections(ConnectionsBatch),
    Log(LogEntry),
    Notice(Notice),
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CorePhase {
    #[default]
    Stopped,
    Starting,
    Running,
    Stopping,
    Faulted,
}

impl CorePhase {
    pub fn is_running(self) -> bool {
        matches!(self, Self::Running)
    }

    pub fn is_busy(self) -> bool {
        matches!(self, Self::Starting | Self::Stopping)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CoreStatus {
    pub phase: CorePhase,
    pub message: Option<String>,
    pub stderr_tail: Vec<String>,
    pub pid: Option<u32>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppSnapshot {
    pub revision: u64,
    pub core: CoreStatus,
    pub profiles: Vec<ProfileSummary>,
    pub active_profile: Option<String>,
    pub config: Option<ConfigSummary>,
    pub groups: Vec<ProxyGroup>,
    /// All proxies returned by the kernel, including group names and built-ins.
    pub proxies: Vec<ProxyNode>,
    pub rules: Vec<RuleView>,
    pub connections: Vec<ConnectionView>,
    pub traffic: TrafficState,
    pub memory_bytes: u64,
    /// Non-fatal startup warnings captured from the kernel's stderr/stdout,
    /// such as a configured listener port that could not be bound.
    pub startup_warnings: Vec<String>,
    /// State of the user-facing proxy switch (system proxy). Independent of
    /// the always-on kernel lifecycle in `core`.
    pub proxy: ProxyStatus,
}

impl AppSnapshot {
    pub fn proxy(&self, name: &str) -> Option<&ProxyNode> {
        self.proxies.iter().find(|proxy| proxy.name == name)
    }

    pub fn group(&self, name: &str) -> Option<&ProxyGroup> {
        self.groups.iter().find(|group| group.name == name)
    }

    pub fn active_profile(&self) -> Option<&ProfileSummary> {
        let id = self.active_profile.as_deref()?;
        self.profiles.iter().find(|profile| profile.id == id)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProfileSummary {
    pub id: String,
    pub name: String,
    /// `default`, `manual` or `file`.
    pub source: String,
    pub updated_at: u64,
    pub size_bytes: u64,
    /// Whether a `last-good.yaml` backup exists for this profile.
    pub has_last_good: bool,
}

/// Preview produced by offline validation of a YAML profile.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProfilePreview {
    pub mixed_port: u16,
    pub http_port: u16,
    pub socks_port: u16,
    pub mode: String,
    pub allow_lan: bool,
    pub proxy_count: usize,
    pub group_count: usize,
    pub rule_count: usize,
    pub dns_enabled: bool,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConfigSummary {
    pub mode: String,
    pub log_level: String,
    pub mixed_port: u16,
    pub socks_port: u16,
    pub http_port: u16,
    pub allow_lan: bool,
    pub bind_address: String,
    pub ipv6: bool,
    pub sniffing: bool,
    pub tun_enabled: bool,
}

/// Local listener endpoints that a system proxy should point at.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProxyEndpoints {
    pub http: Option<u16>,
    pub https: Option<u16>,
    pub socks: Option<u16>,
}

impl ProxyEndpoints {
    pub fn from_config(config: &ConfigSummary) -> Self {
        let http = if config.mixed_port > 0 {
            Some(config.mixed_port)
        } else if config.http_port > 0 {
            Some(config.http_port)
        } else {
            None
        };
        let socks = if config.mixed_port > 0 {
            Some(config.mixed_port)
        } else if config.socks_port > 0 {
            Some(config.socks_port)
        } else {
            None
        };
        Self {
            http,
            https: http,
            socks,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.http.is_none() && self.https.is_none() && self.socks.is_none()
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProxyPhase {
    /// Kernel may be running; system traffic is not redirected.
    #[default]
    Off,
    Enabling,
    On,
    Disabling,
    /// The last enable/disable/restore operation failed; `message` explains
    /// how to recover.
    Error,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProxyStatus {
    pub phase: ProxyPhase,
    pub message: Option<String>,
    /// Endpoints currently applied (or being applied) to the system proxy.
    pub endpoints: ProxyEndpoints,
    /// Enabled network services taken over, e.g. Wi-Fi / Ethernet.
    pub services: Vec<String>,
    /// Non-fatal notes shown to the user while the proxy is active.
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProxyNode {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub alive: bool,
    pub udp: bool,
    pub delay: Option<u16>,
    pub history: Vec<u16>,
    pub provider: String,
    /// Present for groups only.
    pub now: Option<String>,
    /// Present for groups only.
    pub all: Option<Vec<String>>,
    pub fixed: Option<String>,
    pub test_url: Option<String>,
    pub hidden: bool,
}

impl ProxyNode {
    pub fn is_group(&self) -> bool {
        self.all.is_some()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProxyGroup {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub now: String,
    pub all: Vec<String>,
    pub alive: bool,
    pub delay: Option<u16>,
    pub fixed: Option<String>,
    pub hidden: bool,
    pub test_url: Option<String>,
}

impl ProxyGroup {
    pub fn is_selector(&self) -> bool {
        self.kind.eq_ignore_ascii_case("Selector")
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RuleView {
    pub index: usize,
    #[serde(rename = "type")]
    pub kind: String,
    pub payload: String,
    pub proxy: String,
    pub size: i64,
    pub disabled: bool,
    pub hit_count: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConnectionView {
    pub id: String,
    pub host: String,
    pub destination_ip: String,
    pub destination_port: u16,
    pub network: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub inbound: String,
    pub process: String,
    pub upload: u64,
    pub download: u64,
    pub start: String,
    pub chains: Vec<String>,
    pub rule: String,
    pub rule_payload: String,
}

impl ConnectionView {
    /// Best title for a connection: the requested host, otherwise destination IP.
    pub fn display_host(&self) -> String {
        if !self.host.is_empty() {
            return self.host.clone();
        }
        if self.destination_ip.is_empty() {
            return "未知目标".to_string();
        }
        format!("{}:{}", self.destination_ip, self.destination_port)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TrafficState {
    /// Bytes per second.
    pub up: u64,
    /// Bytes per second.
    pub down: u64,
    pub up_total: u64,
    pub down_total: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConnectionsBatch {
    pub connections: Vec<ConnectionView>,
    pub memory_bytes: u64,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LogLevel {
    Debug,
    #[default]
    Info,
    Warning,
    Error,
}

impl LogLevel {
    pub fn parse(raw: &str) -> Self {
        match raw.to_ascii_lowercase().as_str() {
            "debug" | "trace" => Self::Debug,
            "warn" | "warning" => Self::Warning,
            "error" => Self::Error,
            _ => Self::Info,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct LogEntry {
    pub time: String,
    pub level: LogLevel,
    /// `api` for kernel `/logs`, `stdout`/`stderr` during startup.
    pub source: String,
    pub message: String,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NoticeLevel {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Notice {
    pub id: u64,
    pub level: NoticeLevel,
    pub title: String,
    pub message: String,
}
