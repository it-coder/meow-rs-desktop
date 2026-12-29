//! Desktop proxy switch backed by the operating system's HTTP/HTTPS/SOCKS
//! system proxy settings, independent from the always-on meow kernel.
//!
//! The controller snapshots every enabled network service before enabling,
//! persists that snapshot before touching the system, verifies on disable that
//! the values are still ours (so manual user changes are never overwritten),
//! and restores the snapshot afterwards.

use crate::types::ProxyEndpoints;
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub const PROXY_STATE_FILE: &str = "system_proxy_state.json";
pub const SYSTEM_PROXY_HOST: &str = "127.0.0.1";

/// Domains/CIDRs that must never be sent to the local proxy when it is
/// installed as a system proxy. Existing entries on a service are preserved.
pub const DEFAULT_BYPASS_DOMAINS: [&str; 7] = [
    "127.0.0.1",
    "localhost",
    "*.local",
    "169.254.0.0/16",
    "192.168.0.0/16",
    "10.0.0.0/8",
    "172.16.0.0/12",
];

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProxySetting {
    pub enabled: bool,
    pub server: String,
    pub port: u16,
    pub authenticated: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ServiceProxySnapshot {
    pub service: String,
    pub http: ProxySetting,
    pub https: ProxySetting,
    pub socks: ProxySetting,
    pub bypass: Vec<String>,
    pub auto_proxy_enabled: bool,
    pub auto_discovery_enabled: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SystemProxySnapshot {
    pub services: Vec<ServiceProxySnapshot>,
}

/// Desired state for one network service. `None` disables that protocol.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceProxyDesired {
    pub http: Option<u16>,
    pub https: Option<u16>,
    pub socks: Option<u16>,
    pub bypass: Vec<String>,
}

pub trait SystemProxyBackend: Send + Sync {
    fn list_services(&self) -> Result<Vec<String>, String>;
    fn read_service(&self, service: &str) -> Result<ServiceProxySnapshot, String>;
    fn write_service(&self, service: &str, desired: &ServiceProxyDesired) -> Result<(), String>;
    fn restore_service(&self, snapshot: &ServiceProxySnapshot) -> Result<(), String>;
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PersistedService {
    snapshot: ServiceProxySnapshot,
    expected_bypass: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PersistedProxyState {
    schema_version: u32,
    applied: ProxyEndpoints,
    services: Vec<PersistedService>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProxyEnableOutcome {
    pub services: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProxyDisableOutcome {
    pub restored_services: usize,
    pub warnings: Vec<String>,
}

pub struct SystemProxyController {
    backend: Arc<dyn SystemProxyBackend>,
    state_path: PathBuf,
}

impl SystemProxyController {
    pub fn new(backend: Arc<dyn SystemProxyBackend>, app_data_root: &Path) -> Self {
        Self {
            backend,
            state_path: app_data_root.join(PROXY_STATE_FILE),
        }
    }

    pub fn has_state_file(&self) -> bool {
        self.state_path.is_file()
    }

    pub fn enable(&self, endpoints: &ProxyEndpoints) -> Result<ProxyEnableOutcome, String> {
        if endpoints.is_empty() {
            return Err("当前配置没有可用的 HTTP/SOCKS 本地代理端口。".to_string());
        }
        if self.state_path.exists() {
            return Err(
                "检测到尚未恢复的系统代理接管状态；请先点击“关闭代理/恢复系统代理”，确认恢复后再重新开启。"
                    .to_string(),
            );
        }
        let names = self.backend.list_services()?;
        if names.is_empty() {
            return Err("没有找到可配置的网络服务（Wi-Fi / 以太网等）。".to_string());
        }
        let mut warnings = Vec::new();
        let mut persisted_services = Vec::with_capacity(names.len());
        for name in names {
            let snapshot = self.backend.read_service(&name)?;
            for (label, setting) in [
                ("HTTP", &snapshot.http),
                ("HTTPS", &snapshot.https),
                ("SOCKS", &snapshot.socks),
            ] {
                if setting.authenticated {
                    return Err(format!(
                        "网络服务「{name}」的 {label} 系统代理启用了认证；客户端无法安全接管且无法恢复凭据。请先在系统设置中关闭认证代理后重试。"
                    ));
                }
            }
            if snapshot.auto_proxy_enabled || snapshot.auto_discovery_enabled {
                warnings.push(format!(
                    "网络服务「{name}」启用了自动代理（PAC/自动发现）；客户端不会修改 PAC 设置，系统可能优先使用 PAC 而忽略本地代理。"
                ));
            }
            let expected_bypass = merge_bypass(&snapshot.bypass);
            persisted_services.push(PersistedService {
                snapshot,
                expected_bypass,
            });
        }
        if endpoints.http.is_none() {
            warnings.push(
                "当前配置未提供 HTTP 代理端口：仅会启用 SOCKS 系统代理，只支持系统 HTTP 代理的应用可能无法经代理访问。"
                    .to_string(),
            );
        }
        if endpoints.socks.is_none() {
            warnings.push(
                "当前配置未提供 SOCKS 代理端口：SOCKS 系统代理保持关闭，部分应用可能不走代理。"
                    .to_string(),
            );
        }

        let state = PersistedProxyState {
            schema_version: 1,
            applied: endpoints.clone(),
            services: persisted_services,
        };
        // Persist before making any system change so a crash mid-apply leaves
        // a recoverable snapshot.
        self.save_state(&state)?;

        let mut changed = Vec::new();
        for (index, entry) in state.services.iter().enumerate() {
            let desired = ServiceProxyDesired {
                http: endpoints.http,
                https: endpoints.https,
                socks: endpoints.socks,
                bypass: entry.expected_bypass.clone(),
            };
            match self
                .backend
                .write_service(&entry.snapshot.service, &desired)
            {
                Ok(()) => changed.push(index),
                Err(error) => {
                    let mut rollback_errors = Vec::new();
                    // The failing service may have been partially written.
                    if let Err(rollback) = self.backend.restore_service(&entry.snapshot) {
                        rollback_errors.push(format!("{}: {rollback}", entry.snapshot.service));
                    }
                    for &index in changed.iter().rev() {
                        let previous = &state.services[index];
                        if let Err(rollback) = self.backend.restore_service(&previous.snapshot) {
                            rollback_errors
                                .push(format!("{}: {rollback}", previous.snapshot.service));
                        }
                    }
                    if rollback_errors.is_empty() {
                        let _ = fs::remove_file(&self.state_path);
                        return Err(format!(
                            "应用系统代理到网络服务「{}」失败：{error}。已恢复原系统代理设置。",
                            entry.snapshot.service
                        ));
                    }
                    return Err(format!(
                        "应用系统代理到网络服务「{}」失败：{error}。自动回滚未完全成功：{}。接管快照已保留；请解决权限问题后点击“关闭代理/恢复系统代理”，或到系统设置手动恢复。",
                        entry.snapshot.service,
                        rollback_errors.join("；")
                    ));
                }
            }
        }
        Ok(ProxyEnableOutcome {
            services: state
                .services
                .iter()
                .map(|entry| entry.snapshot.service.clone())
                .collect(),
            warnings,
        })
    }

    /// Restore the snapshot captured by `enable`. Returns `Ok(None)` when
    /// there is no persisted takeover state.
    pub fn disable(&self) -> Result<Option<ProxyDisableOutcome>, String> {
        let Some(state) = self.load_state()? else {
            return Ok(None);
        };
        let service_names = self.backend.list_services()?;
        let mut restored_services = 0;
        let mut warnings = Vec::new();
        let mut errors = Vec::new();
        for entry in &state.services {
            let name = &entry.snapshot.service;
            if !service_names.iter().any(|candidate| candidate == name) {
                warnings.push(format!(
                    "网络服务「{name}」已不存在或已停用，未恢复它的代理设置。"
                ));
                continue;
            }
            let current = match self.backend.read_service(name) {
                Ok(current) => current,
                Err(error) => {
                    errors.push(format!("{name}: 读取当前代理失败：{error}"));
                    continue;
                }
            };
            if !matches_applied(&current, &state.applied, &entry.expected_bypass) {
                warnings.push(format!(
                    "网络服务「{name}」的代理设置已被其他程序修改，客户端不会覆盖你的修改。"
                ));
                continue;
            }
            match self.backend.restore_service(&entry.snapshot) {
                Ok(()) => restored_services += 1,
                Err(error) => errors.push(format!("{name}: {error}")),
            }
        }
        if errors.is_empty() {
            let _ = fs::remove_file(&self.state_path);
            Ok(Some(ProxyDisableOutcome {
                restored_services,
                warnings,
            }))
        } else {
            Err(format!(
                "恢复系统代理时部分服务失败：{}。接管快照已保留，请解决后重试，或到系统设置手动恢复。",
                errors.join("；")
            ))
        }
    }

    /// Called at application startup to clean up after a crash while the
    /// system proxy was active.
    pub fn recover_stale(&self) -> Result<Option<ProxyDisableOutcome>, String> {
        if !self.has_state_file() {
            return Ok(None);
        }
        self.disable()
    }

    fn save_state(&self, state: &PersistedProxyState) -> Result<(), String> {
        if let Some(parent) = self.state_path.parent() {
            fs::create_dir_all(parent).map_err(|error| format!("无法创建代理状态目录：{error}"))?;
        }
        let bytes = serde_json::to_vec_pretty(state)
            .map_err(|error| format!("无法序列化系统代理快照：{error}"))?;
        let tmp = self
            .state_path
            .with_extension(format!("json.{}.tmp", std::process::id()));
        let mut options = OpenOptions::new();
        options.create(true).truncate(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&tmp)
            .map_err(|error| format!("无法写入系统代理快照：{error}"))?;
        file.write_all(&bytes)
            .map_err(|error| format!("无法写入系统代理快照：{error}"))?;
        file.sync_all()
            .map_err(|error| format!("无法同步系统代理快照：{error}"))?;
        drop(file);
        fs::rename(&tmp, &self.state_path)
            .map_err(|error| format!("无法保存系统代理快照：{error}"))?;
        Ok(())
    }

    fn load_state(&self) -> Result<Option<PersistedProxyState>, String> {
        if !self.state_path.exists() {
            return Ok(None);
        }
        let bytes =
            fs::read(&self.state_path).map_err(|error| format!("无法读取系统代理快照：{error}"))?;
        serde_json::from_slice(&bytes).map(Some).map_err(|error| {
            format!(
                "系统代理接管状态文件损坏（{}）：{error}。为避免误改系统设置，客户端不会自动修改代理；请检查并恢复系统设置后删除该文件或重试。",
                self.state_path.display()
            )
        })
    }
}

pub fn merge_bypass(existing: &[String]) -> Vec<String> {
    let mut merged = existing.to_vec();
    for domain in DEFAULT_BYPASS_DOMAINS {
        if !merged.iter().any(|entry| entry == domain) {
            merged.push(domain.to_string());
        }
    }
    merged
}

fn matches_protocol(current: &ProxySetting, expected: Option<u16>) -> bool {
    match expected {
        Some(port) => {
            current.enabled
                && !current.authenticated
                && current.server == SYSTEM_PROXY_HOST
                && current.port == port
        }
        None => !current.enabled,
    }
}

fn matches_applied(
    current: &ServiceProxySnapshot,
    applied: &ProxyEndpoints,
    expected_bypass: &[String],
) -> bool {
    matches_protocol(&current.http, applied.http)
        && matches_protocol(&current.https, applied.https)
        && matches_protocol(&current.socks, applied.socks)
        && current.bypass == expected_bypass
}

pub fn default_system_proxy_backend() -> Arc<dyn SystemProxyBackend> {
    #[cfg(target_os = "macos")]
    {
        Arc::new(MacOsSystemProxyBackend)
    }
    #[cfg(not(target_os = "macos"))]
    {
        Arc::new(UnsupportedSystemProxyBackend)
    }
}

// ---------------------------------------------------------------------------
// In-memory backend used by debug UI builds and tests; never selected by a
// release build unless explicitly injected through `spawn_with_proxy_backend`.
// ---------------------------------------------------------------------------

fn simulated_service(name: &str) -> ServiceProxySnapshot {
    let setting = ProxySetting {
        enabled: false,
        server: SYSTEM_PROXY_HOST.to_string(),
        port: 7890,
        authenticated: false,
    };
    ServiceProxySnapshot {
        service: name.to_string(),
        http: setting.clone(),
        https: setting.clone(),
        socks: setting,
        bypass: vec![
            "127.0.0.1/8".to_string(),
            "localhost".to_string(),
            "*.local".to_string(),
        ],
        auto_proxy_enabled: false,
        auto_discovery_enabled: false,
    }
}

#[derive(Default)]
pub struct SimulatedSystemProxyBackend {
    services: Mutex<Vec<ServiceProxySnapshot>>,
}

impl SimulatedSystemProxyBackend {
    pub fn new() -> Self {
        let backend = Self::default();
        *backend.services.lock().unwrap() =
            vec![simulated_service("Wi-Fi"), simulated_service("Ethernet")];
        backend
    }

    pub fn current(&self) -> Vec<ServiceProxySnapshot> {
        self.services.lock().unwrap().clone()
    }

    pub fn set_auto_proxy(&self, service: &str, auto_proxy: bool, auto_discovery: bool) {
        let mut services = self.services.lock().unwrap();
        if let Some(entry) = services.iter_mut().find(|entry| entry.service == service) {
            entry.auto_proxy_enabled = auto_proxy;
            entry.auto_discovery_enabled = auto_discovery;
        }
    }
}

impl SystemProxyBackend for SimulatedSystemProxyBackend {
    fn list_services(&self) -> Result<Vec<String>, String> {
        Ok(self
            .services
            .lock()
            .unwrap()
            .iter()
            .map(|entry| entry.service.clone())
            .collect())
    }

    fn read_service(&self, service: &str) -> Result<ServiceProxySnapshot, String> {
        self.services
            .lock()
            .unwrap()
            .iter()
            .find(|entry| entry.service == service)
            .cloned()
            .ok_or_else(|| format!("模拟后端中没有网络服务「{service}」"))
    }

    fn write_service(&self, service: &str, desired: &ServiceProxyDesired) -> Result<(), String> {
        let mut services = self.services.lock().unwrap();
        let entry = services
            .iter_mut()
            .find(|entry| entry.service == service)
            .ok_or_else(|| format!("模拟后端中没有网络服务「{service}」"))?;
        apply_desired(entry, desired);
        Ok(())
    }

    fn restore_service(&self, snapshot: &ServiceProxySnapshot) -> Result<(), String> {
        let mut services = self.services.lock().unwrap();
        if let Some(entry) = services
            .iter_mut()
            .find(|entry| entry.service == snapshot.service)
        {
            *entry = snapshot.clone();
        }
        Ok(())
    }
}

fn apply_desired(entry: &mut ServiceProxySnapshot, desired: &ServiceProxyDesired) {
    fn set(setting: &mut ProxySetting, port: Option<u16>) {
        if let Some(port) = port {
            setting.enabled = true;
            setting.server = SYSTEM_PROXY_HOST.to_string();
            setting.port = port;
            setting.authenticated = false;
        } else {
            setting.enabled = false;
        }
    }
    set(&mut entry.http, desired.http);
    set(&mut entry.https, desired.https);
    set(&mut entry.socks, desired.socks);
    entry.bypass = desired.bypass.clone();
}

#[cfg(not(target_os = "macos"))]
pub struct UnsupportedSystemProxyBackend;

#[cfg(not(target_os = "macos"))]
impl SystemProxyBackend for UnsupportedSystemProxyBackend {
    fn list_services(&self) -> Result<Vec<String>, String> {
        Err("系统代理控制目前仅实现了 macOS 版本。".to_string())
    }

    fn read_service(&self, _service: &str) -> Result<ServiceProxySnapshot, String> {
        Err("系统代理控制目前仅实现了 macOS 版本。".to_string())
    }

    fn write_service(&self, _service: &str, _desired: &ServiceProxyDesired) -> Result<(), String> {
        Err("系统代理控制目前仅实现了 macOS 版本。".to_string())
    }

    fn restore_service(&self, _snapshot: &ServiceProxySnapshot) -> Result<(), String> {
        Err("系统代理控制目前仅实现了 macOS 版本。".to_string())
    }
}

// ---------------------------------------------------------------------------
// macOS implementation backed by `/usr/sbin/networksetup`.
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
const NETWORKSETUP: &str = "/usr/sbin/networksetup";

#[cfg(target_os = "macos")]
pub struct MacOsSystemProxyBackend;

#[cfg(target_os = "macos")]
impl MacOsSystemProxyBackend {
    fn run_text(&self, args: &[&str]) -> Result<String, String> {
        let owned: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
        run_networksetup(&owned)
    }

    fn run_batch(&self, commands: &[Vec<String>]) -> Result<(), String> {
        if commands.is_empty() {
            return Ok(());
        }
        let mut direct_failure = None;
        for command in commands {
            if let Err(error) = run_networksetup(command) {
                direct_failure = Some(error);
                break;
            }
        }
        let Some(error) = direct_failure else {
            return Ok(());
        };
        if is_permission_error(&error) {
            return run_batch_privileged(commands).map_err(|privileged| {
                format!(
                    "修改系统代理需要管理员授权，但授权执行失败：{privileged}（直接执行错误：{error}）"
                )
            });
        }
        Err(error)
    }
}

#[cfg(target_os = "macos")]
impl SystemProxyBackend for MacOsSystemProxyBackend {
    fn list_services(&self) -> Result<Vec<String>, String> {
        let text = self.run_text(&["-listallnetworkservices"])?;
        Ok(parse_services(&text))
    }

    fn read_service(&self, service: &str) -> Result<ServiceProxySnapshot, String> {
        validate_service_name(service)?;
        let http = parse_proxy_output(&self.run_text(&["-getwebproxy", service])?)?;
        let https = parse_proxy_output(&self.run_text(&["-getsecurewebproxy", service])?)?;
        let socks = parse_proxy_output(&self.run_text(&["-getsocksfirewallproxy", service])?)?;
        let bypass = parse_bypass_output(&self.run_text(&["-getproxybypassdomains", service])?);
        let auto_proxy_enabled =
            parse_auto_proxy_enabled(&self.run_text(&["-getautoproxyurl", service])?)?;
        let auto_discovery_enabled =
            parse_auto_discovery(&self.run_text(&["-getproxyautodiscovery", service])?)?;
        Ok(ServiceProxySnapshot {
            service: service.to_string(),
            http,
            https,
            socks,
            bypass,
            auto_proxy_enabled,
            auto_discovery_enabled,
        })
    }

    fn write_service(&self, service: &str, desired: &ServiceProxyDesired) -> Result<(), String> {
        validate_service_name(service)?;
        self.run_batch(&build_desired_commands(service, desired))
    }

    fn restore_service(&self, snapshot: &ServiceProxySnapshot) -> Result<(), String> {
        validate_service_name(&snapshot.service)?;
        self.run_batch(&build_restore_commands(snapshot))
    }
}

#[cfg(target_os = "macos")]
fn validate_service_name(service: &str) -> Result<(), String> {
    if service.is_empty() || service.chars().any(|ch| ch.is_control()) {
        return Err("网络服务名称包含非法字符。".to_string());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn parse_services(text: &str) -> Vec<String> {
    text.lines()
        .filter(|line| {
            let trimmed = line.trim();
            !trimmed.is_empty() && !trimmed.starts_with('*') && !trimmed.starts_with("An asterisk")
        })
        .map(|line| line.trim_end_matches('\r').to_string())
        .collect()
}

#[cfg(target_os = "macos")]
fn parse_bool_token(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "yes" | "true" | "on" => Some(true),
        "0" | "no" | "false" | "off" => Some(false),
        _ => None,
    }
}

#[cfg(target_os = "macos")]
fn parse_proxy_output(text: &str) -> Result<ProxySetting, String> {
    let mut setting = ProxySetting::default();
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match key.trim().to_ascii_lowercase().as_str() {
            "enabled" => {
                setting.enabled = parse_bool_token(value)
                    .ok_or_else(|| format!("无法解析 networksetup 的 Enabled 字段：{value}"))?;
            }
            "server" => setting.server = value.to_string(),
            "port" => {
                setting.port = value
                    .parse::<u16>()
                    .map_err(|_| format!("无法解析 networksetup 的 Port 字段：{value}"))?;
            }
            "authenticated proxy enabled" => {
                setting.authenticated = parse_bool_token(value).unwrap_or(false);
            }
            _ => {}
        }
    }
    Ok(setting)
}

#[cfg(target_os = "macos")]
fn parse_bypass_output(text: &str) -> Vec<String> {
    if text.contains("aren't any bypass") {
        return Vec::new();
    }
    text.lines()
        .map(str::trim)
        .filter(|line| {
            !line.is_empty() && !line.starts_with("** Error") && !line.contains("aren't any bypass")
        })
        .map(str::to_string)
        .collect()
}

#[cfg(target_os = "macos")]
fn parse_auto_proxy_enabled(text: &str) -> Result<bool, String> {
    for line in text.lines() {
        if let Some((key, value)) = line.split_once(':')
            && key.trim().eq_ignore_ascii_case("enabled")
        {
            return parse_bool_token(value)
                .ok_or_else(|| format!("无法解析自动代理 Enabled 字段：{value}"));
        }
    }
    Ok(false)
}

#[cfg(target_os = "macos")]
fn parse_auto_discovery(text: &str) -> Result<bool, String> {
    for line in text.lines() {
        if let Some((key, value)) = line.split_once(':')
            && key.trim().eq_ignore_ascii_case("auto proxy discovery")
        {
            return parse_bool_token(value).ok_or_else(|| format!("无法解析自动发现字段：{value}"));
        }
    }
    Ok(false)
}

#[cfg(target_os = "macos")]
fn build_protocol_commands(
    service: &str,
    protocol: &str,
    setting: &ProxySetting,
) -> Vec<Vec<String>> {
    let (set_cmd, state_cmd) = match protocol {
        "http" => ("-setwebproxy", "-setwebproxystate"),
        "https" => ("-setsecurewebproxy", "-setsecurewebproxystate"),
        _ => ("-setsocksfirewallproxy", "-setsocksfirewallproxystate"),
    };
    let server = if setting.server.trim().is_empty() {
        SYSTEM_PROXY_HOST
    } else {
        setting.server.trim()
    };
    vec![
        vec![
            set_cmd.to_string(),
            service.to_string(),
            server.to_string(),
            setting.port.to_string(),
            "off".to_string(),
        ],
        vec![
            state_cmd.to_string(),
            service.to_string(),
            if setting.enabled { "on" } else { "off" }.to_string(),
        ],
    ]
}

#[cfg(target_os = "macos")]
fn build_bypass_commands(service: &str, bypass: &[String]) -> Vec<Vec<String>> {
    let mut args = vec!["-setproxybypassdomains".to_string(), service.to_string()];
    if bypass.is_empty() {
        args.push("Empty".to_string());
    } else {
        args.extend(bypass.iter().cloned());
    }
    vec![args]
}

#[cfg(target_os = "macos")]
fn build_desired_commands(service: &str, desired: &ServiceProxyDesired) -> Vec<Vec<String>> {
    let mut commands = Vec::new();
    let desired_http = ProxySetting {
        enabled: desired.http.is_some(),
        server: SYSTEM_PROXY_HOST.to_string(),
        port: desired.http.unwrap_or(0),
        authenticated: false,
    };
    if desired.http.is_some() {
        commands.extend(build_protocol_commands(service, "http", &desired_http));
    } else {
        commands.push(vec![
            "-setwebproxystate".to_string(),
            service.to_string(),
            "off".to_string(),
        ]);
    }
    let desired_https = ProxySetting {
        enabled: desired.https.is_some(),
        server: SYSTEM_PROXY_HOST.to_string(),
        port: desired.https.unwrap_or(0),
        authenticated: false,
    };
    if desired.https.is_some() {
        commands.extend(build_protocol_commands(service, "https", &desired_https));
    } else {
        commands.push(vec![
            "-setsecurewebproxystate".to_string(),
            service.to_string(),
            "off".to_string(),
        ]);
    }
    let desired_socks = ProxySetting {
        enabled: desired.socks.is_some(),
        server: SYSTEM_PROXY_HOST.to_string(),
        port: desired.socks.unwrap_or(0),
        authenticated: false,
    };
    if desired.socks.is_some() {
        commands.extend(build_protocol_commands(service, "socks", &desired_socks));
    } else {
        commands.push(vec![
            "-setsocksfirewallproxystate".to_string(),
            service.to_string(),
            "off".to_string(),
        ]);
    }
    commands.extend(build_bypass_commands(service, &desired.bypass));
    commands
}

#[cfg(target_os = "macos")]
fn build_restore_commands(snapshot: &ServiceProxySnapshot) -> Vec<Vec<String>> {
    let mut commands = Vec::new();
    commands.extend(build_protocol_commands(
        &snapshot.service,
        "http",
        &snapshot.http,
    ));
    commands.extend(build_protocol_commands(
        &snapshot.service,
        "https",
        &snapshot.https,
    ));
    commands.extend(build_protocol_commands(
        &snapshot.service,
        "socks",
        &snapshot.socks,
    ));
    commands.extend(build_bypass_commands(&snapshot.service, &snapshot.bypass));
    commands
}

#[cfg(target_os = "macos")]
fn run_networksetup(args: &[String]) -> Result<String, String> {
    let output = std::process::Command::new(NETWORKSETUP)
        .args(args)
        .output()
        .map_err(|error| format!("无法执行 networksetup：{error}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    let combined = match (stdout.trim().is_empty(), stderr.trim().is_empty()) {
        (false, false) => format!("{}\n{}", stdout.trim(), stderr.trim()),
        (false, true) => stdout.trim().to_string(),
        (true, false) => stderr.trim().to_string(),
        (true, true) => String::new(),
    };
    let is_error = !output.status.success()
        || combined.contains("** Error:")
        || combined.to_ascii_lowercase().contains("you must be root");
    if is_error {
        return Err(format!(
            "networksetup {} 失败：{}",
            args.first().map(String::as_str).unwrap_or(""),
            if combined.is_empty() {
                "未知错误".to_string()
            } else {
                combined
            }
        ));
    }
    Ok(stdout)
}

#[cfg(target_os = "macos")]
fn is_permission_error(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    lower.contains("must be root")
        || lower.contains("not authorized")
        || lower.contains("operation not permitted")
        || lower.contains("administrator")
        || lower.contains("authorization")
}

#[cfg(target_os = "macos")]
fn shell_quote(argument: &str) -> String {
    format!("'{}'", argument.replace('\'', "'\\''"))
}

#[cfg(target_os = "macos")]
fn applescript_string_escape(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

#[cfg(target_os = "macos")]
fn run_batch_privileged(commands: &[Vec<String>]) -> Result<(), String> {
    let script = commands
        .iter()
        .map(|args| {
            let mut parts = vec![shell_quote(NETWORKSETUP)];
            parts.extend(args.iter().map(|argument| shell_quote(argument)));
            parts.join(" ")
        })
        .collect::<Vec<_>>()
        .join(" && ");
    let applescript = format!(
        "do shell script \"{}\" with administrator privileges",
        applescript_string_escape(&script)
    );
    let output = std::process::Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(applescript)
        .output()
        .map_err(|error| format!("无法启动管理员授权对话框：{error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let message = if stderr.trim().is_empty() {
            stdout.trim().to_string()
        } else {
            stderr.trim().to_string()
        };
        return Err(if message.is_empty() {
            "管理员授权被取消或执行失败。".to_string()
        } else {
            message
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_root(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "meow-desktop-proxy-{label}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or_default()
        ))
    }

    #[test]
    fn merges_bypass_without_duplicates() {
        let existing = vec!["localhost".to_string(), "corp.test".to_string()];
        let merged = merge_bypass(&existing);
        assert_eq!(merged[0], "localhost");
        assert_eq!(merged[1], "corp.test");
        assert!(merged.contains(&"127.0.0.1".to_string()));
        assert_eq!(
            merged.iter().filter(|entry| *entry == "localhost").count(),
            1
        );
    }

    #[test]
    fn enable_and_disable_roundtrip_restores_snapshot() {
        let root = temp_root("roundtrip");
        let backend = Arc::new(SimulatedSystemProxyBackend::new());
        let before = backend.current();
        let controller = SystemProxyController::new(backend.clone(), &root);
        let endpoints = ProxyEndpoints {
            http: Some(7890),
            https: Some(7890),
            socks: Some(7891),
        };
        let outcome = controller.enable(&endpoints).unwrap();
        assert_eq!(outcome.services, vec!["Wi-Fi", "Ethernet"]);
        assert!(controller.has_state_file());
        let applied = backend.current();
        assert!(applied[0].http.enabled);
        assert_eq!(applied[0].http.port, 7890);
        assert_eq!(applied[0].socks.port, 7891);
        assert!(applied[0].bypass.contains(&"127.0.0.1".to_string()));

        let disabled = controller.disable().unwrap().unwrap();
        assert_eq!(disabled.restored_services, 2);
        assert!(disabled.warnings.is_empty());
        assert_eq!(backend.current(), before);
        assert!(!controller.has_state_file());
    }

    #[test]
    fn manual_change_is_not_overwritten_on_disable() {
        let root = temp_root("manual");
        let backend = Arc::new(SimulatedSystemProxyBackend::new());
        let controller = SystemProxyController::new(backend.clone(), &root);
        let endpoints = ProxyEndpoints {
            http: Some(18080),
            https: Some(18080),
            socks: Some(18080),
        };
        controller.enable(&endpoints).unwrap();
        // Simulate another program changing Wi-Fi's HTTP proxy after enable.
        backend
            .write_service(
                "Wi-Fi",
                &ServiceProxyDesired {
                    http: Some(8888),
                    https: Some(18080),
                    socks: Some(18080),
                    bypass: merge_bypass(&simulated_service("Wi-Fi").bypass),
                },
            )
            .unwrap();
        let disabled = controller.disable().unwrap().unwrap();
        assert_eq!(disabled.restored_services, 1, "only Ethernet is restored");
        assert!(disabled.warnings.iter().any(|line| line.contains("Wi-Fi")));
        let current = backend.current();
        let wifi = current
            .iter()
            .find(|entry| entry.service == "Wi-Fi")
            .unwrap();
        assert_eq!(wifi.http.port, 8888, "manual Wi-Fi change is preserved");
        let ethernet = current
            .iter()
            .find(|entry| entry.service == "Ethernet")
            .unwrap();
        assert!(!ethernet.http.enabled);
        assert!(!controller.has_state_file());
    }

    #[test]
    fn stale_takeover_is_detected_before_enabling_again() {
        let root = temp_root("stale");
        let backend = Arc::new(SimulatedSystemProxyBackend::new());
        let controller = SystemProxyController::new(backend.clone(), &root);
        let endpoints = ProxyEndpoints {
            http: Some(7890),
            https: Some(7890),
            socks: Some(7890),
        };
        controller.enable(&endpoints).unwrap();
        let error = controller.enable(&endpoints).unwrap_err();
        assert!(error.contains("尚未恢复"));
        assert!(controller.recover_stale().unwrap().is_some());
        assert!(!controller.has_state_file());
    }

    #[test]
    fn authenticated_existing_proxy_aborts_before_writing() {
        let root = temp_root("auth");
        let backend = Arc::new(SimulatedSystemProxyBackend::new());
        {
            let mut services = backend.services.lock().unwrap();
            services[0].http.enabled = true;
            services[0].http.authenticated = true;
        }
        let controller = SystemProxyController::new(backend.clone(), &root);
        let error = controller
            .enable(&ProxyEndpoints {
                http: Some(7890),
                https: Some(7890),
                socks: Some(7890),
            })
            .unwrap_err();
        assert!(error.contains("认证"));
        assert!(!controller.has_state_file());
        assert!(!backend.current()[1].http.enabled);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn parses_networksetup_outputs() {
        let enabled = parse_proxy_output(
            "Enabled: Yes\nServer: 127.0.0.1\nPort: 7890\nAuthenticated Proxy Enabled: 0\n",
        )
        .unwrap();
        assert!(enabled.enabled);
        assert_eq!(enabled.server, "127.0.0.1");
        assert_eq!(enabled.port, 7890);
        assert!(!enabled.authenticated);
        let disabled = parse_proxy_output(
            "Enabled: No\nServer: 127.0.0.1\nPort: 7890\nAuthenticated Proxy Enabled: 1\n",
        )
        .unwrap();
        assert!(!disabled.enabled);
        assert!(disabled.authenticated);
        assert_eq!(
            parse_bypass_output("There aren't any bypass domains set on Wi-Fi.\n"),
            Vec::<String>::new()
        );
        assert_eq!(
            parse_bypass_output("127.0.0.1/8\nlocalhost\n*.local\n"),
            vec!["127.0.0.1/8", "localhost", "*.local"]
        );
        assert!(!parse_auto_proxy_enabled("URL: (null)\nEnabled: No\n").unwrap());
        assert!(!parse_auto_discovery("Auto Proxy Discovery: Off\n").unwrap());
        assert_eq!(
            parse_services(
                "An asterisk (*) denotes that a network service is disabled.\nWi-Fi\n*Bluetooth PAN\nEthernet\n"
            ),
            vec!["Wi-Fi", "Ethernet"]
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn builds_expected_networksetup_commands() {
        let commands = build_desired_commands(
            "Wi-Fi",
            &ServiceProxyDesired {
                http: Some(7890),
                https: Some(7890),
                socks: Some(7891),
                bypass: vec!["localhost".to_string(), "127.0.0.1".to_string()],
            },
        );
        assert_eq!(
            commands[0],
            vec!["-setwebproxy", "Wi-Fi", "127.0.0.1", "7890", "off"]
        );
        assert_eq!(commands[1], vec!["-setwebproxystate", "Wi-Fi", "on"]);
        assert!(commands.iter().any(|command| command
            == &vec![
                "-setsocksfirewallproxy".to_string(),
                "Wi-Fi".to_string(),
                "127.0.0.1".to_string(),
                "7891".to_string(),
                "off".to_string()
            ]));
        let last = commands.last().unwrap();
        assert_eq!(last[0], "-setproxybypassdomains");
        assert!(last.contains(&"127.0.0.1".to_string()));
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "manually run with MEOW_TEST_INACTIVE_SERVICE naming an inactive network service"]
    fn macos_backend_roundtrip_on_named_inactive_service() {
        let Ok(service) = std::env::var("MEOW_TEST_INACTIVE_SERVICE") else {
            eprintln!("set MEOW_TEST_INACTIVE_SERVICE to run this real-backend check");
            return;
        };
        let backend = MacOsSystemProxyBackend;
        let services = backend.list_services().unwrap();
        assert!(
            services.iter().any(|candidate| candidate == &service),
            "service {service:?} is not an enabled network service: {services:?}"
        );
        let before = backend.read_service(&service).unwrap();
        let desired = ServiceProxyDesired {
            http: Some(18991),
            https: Some(18991),
            socks: Some(18992),
            bypass: merge_bypass(&before.bypass),
        };
        backend.write_service(&service, &desired).unwrap();
        let applied = backend.read_service(&service).unwrap();
        assert!(applied.http.enabled);
        assert_eq!(applied.http.server, SYSTEM_PROXY_HOST);
        assert_eq!(applied.http.port, 18991);
        assert_eq!(applied.https.port, 18991);
        assert_eq!(applied.socks.port, 18992);
        assert_eq!(applied.bypass, merge_bypass(&before.bypass));

        backend.restore_service(&before).unwrap();
        let restored = backend.read_service(&service).unwrap();
        assert_eq!(restored.http, before.http);
        assert_eq!(restored.https, before.https);
        assert_eq!(restored.socks, before.socks);
        assert_eq!(restored.bypass, before.bypass);
    }
}
