//! Profile storage, safe-by-default YAML validation and desktop settings.
//!
//! YAML profiles remain standard meow/Clash profiles. The desktop only adds
//! metadata, atomic writes, backups for the last good profile and a validation
//! gate that keeps MVP execution surfaces limited to local proxy transports.

use crate::types::{ProfilePreview, ProfileSummary};
use serde::{Deserialize, Serialize};
use serde_yaml::Value;
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug)]
pub struct DesktopPaths {
    /// Private application data directory (profiles, settings, kernel home).
    pub root: PathBuf,
    /// The `meow` sidecar executable.
    pub core_binary: PathBuf,
}

impl DesktopPaths {
    pub fn discover() -> Option<Self> {
        let root = std::env::var_os("MEOW_DESKTOP_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                directories::ProjectDirs::from("io", "meow", "Meow Desktop")
                    .map(|dirs| dirs.data_dir().to_path_buf())
            })
            .or_else(|| {
                std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".meow-desktop"))
            })?;
        Some(Self {
            root,
            core_binary: resolve_core_binary(),
        })
    }

    pub fn at(root: impl Into<PathBuf>, core_binary: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            core_binary: core_binary.into(),
        }
    }

    pub fn settings_file(&self) -> PathBuf {
        self.root.join("settings.json")
    }

    pub fn core_home(&self) -> PathBuf {
        self.root.join("core")
    }

    pub fn runtime_root(&self) -> PathBuf {
        self.root.join("runtime")
    }
}

/// Resolve the sidecar in this order:
/// 1. explicit `MEOW_DESKTOP_CORE_BIN`,
/// 2. a `meow` binary placed beside the desktop executable (bundled layout),
/// 3. the development build inside the `meow-rs` checkout.
pub fn resolve_core_binary() -> PathBuf {
    if let Some(path) = std::env::var_os("MEOW_DESKTOP_CORE_BIN") {
        return PathBuf::from(path);
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let bundled = dir.join(if cfg!(windows) { "meow.exe" } else { "meow" });
        if bundled.is_file() {
            return bundled;
        }
    }
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap_or_else(|| Path::new("."));
    for profile in ["release", "debug"] {
        let candidate = workspace
            .join("meow-rs")
            .join("target")
            .join(profile)
            .join(if cfg!(windows) { "meow.exe" } else { "meow" });
        if candidate.is_file() {
            return candidate;
        }
    }
    workspace.join("meow-rs/target/debug/meow")
}

/// Geodata files expected by the kernel in its home directory. The desktop
/// ships these alongside the app so profiles referencing GEOIP/GEOSITE/ASN
/// rules do not have to download GitHub release assets before first start.
pub const GEODATA_FILES: [&str; 3] = ["Country.mmdb", "GeoLite2-ASN.mmdb", "geosite.dat"];

fn is_geodata_dir(dir: &Path) -> bool {
    dir.is_dir() && GEODATA_FILES.iter().any(|name| dir.join(name).is_file())
}

/// Directory containing bundled geodata, resolved in this order:
/// 1. explicit `MEOW_DESKTOP_GEODATA_DIR`;
/// 2. a `geodata/` sibling next to the executable (`dist/`);
/// 3. `../Resources/geodata` inside the macOS app bundle;
/// 4. `assets/geodata` in the source checkout for development runs.
pub fn resolve_geodata_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("MEOW_DESKTOP_GEODATA_DIR") {
        let dir = PathBuf::from(dir);
        if dir.is_dir() {
            return Some(dir);
        }
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        for candidate in [dir.join("geodata"), dir.join("../Resources/geodata")] {
            if is_geodata_dir(&candidate) {
                return Some(candidate);
            }
        }
    }
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap_or_else(|| Path::new("."));
    let candidate = workspace.join("assets/geodata");
    is_geodata_dir(&candidate).then_some(candidate)
}

/// Copy bundled geodata into the kernel home before first launch. Existing
/// files are preserved so users can upgrade or customise them independently.
pub fn seed_geodata(core_home: &Path) -> Result<usize, String> {
    let Some(source) = resolve_geodata_dir() else {
        return Ok(0);
    };
    create_private_dir(core_home).map_err(|error| format!("无法创建内核数据目录：{error}"))?;
    let mut copied = 0;
    for name in GEODATA_FILES {
        let from = source.join(name);
        let to = core_home.join(name);
        if !from.is_file() || to.is_file() {
            continue;
        }
        let bytes = fs::read(&from).map_err(|error| format!("读取 {name} 失败：{error}"))?;
        atomic_write(&to, &bytes, false).map_err(|error| format!("写入 {name} 失败：{error}"))?;
        copied += 1;
    }
    Ok(copied)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SettingsFile {
    #[serde(default = "default_schema")]
    pub schema_version: u32,
    #[serde(default)]
    pub active_profile: Option<String>,
}

impl Default for SettingsFile {
    fn default() -> Self {
        Self {
            schema_version: 1,
            active_profile: None,
        }
    }
}

fn default_schema() -> u32 {
    1
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ProfileMeta {
    #[serde(default = "default_schema")]
    schema_version: u32,
    id: String,
    name: String,
    source: String,
    updated_at: u64,
}

pub struct ProfileStore {
    root: PathBuf,
    profiles_dir: PathBuf,
}

impl ProfileStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        let profiles_dir = root.join("profiles");
        Self { root, profiles_dir }
    }

    pub fn init_dirs(&self) -> Result<(), String> {
        for dir in [
            self.root.clone(),
            self.profiles_dir.clone(),
            self.root.join("core"),
            self.root.join("runtime"),
        ] {
            create_private_dir(&dir)
                .map_err(|error| format!("无法创建目录 {}：{error}", dir.display()))?;
        }
        Ok(())
    }

    pub fn load_settings(&self) -> SettingsFile {
        let path = self.root.join("settings.json");
        fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save_settings(&self, settings: &SettingsFile) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(settings).map_err(|error| error.to_string())?;
        atomic_write(&self.root.join("settings.json"), &bytes, true)
            .map_err(|error| format!("无法保存桌面设置：{error}"))
    }

    /// Ensure the store is usable, creating a safe starter profile on first run
    /// and normalising the active profile pointer.
    pub fn ensure_initialized(
        &self,
        settings: &mut SettingsFile,
    ) -> Result<Vec<ProfileSummary>, String> {
        self.init_dirs()?;
        let mut profiles = self.list_profiles();
        if profiles.is_empty() {
            let yaml = sample_profile_yaml();
            let summary = self.write_new_profile("默认配置", "default", &yaml)?;
            settings.active_profile = Some(summary.id);
            self.save_settings(settings)?;
            profiles = self.list_profiles();
        }
        let active_ok = settings
            .active_profile
            .as_deref()
            .is_some_and(|id| profiles.iter().any(|profile| profile.id == id));
        if !active_ok {
            settings.active_profile = profiles.first().map(|profile| profile.id.clone());
            self.save_settings(settings)?;
        }
        Ok(profiles)
    }

    pub fn list_profiles(&self) -> Vec<ProfileSummary> {
        let Ok(entries) = fs::read_dir(&self.profiles_dir) else {
            return Vec::new();
        };
        let mut profiles: Vec<ProfileSummary> = entries
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .filter_map(|entry| self.read_summary(&entry.path()).ok())
            .collect();
        profiles.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.name.cmp(&b.name))
        });
        profiles
    }

    fn read_summary(&self, dir: &Path) -> Result<ProfileSummary, String> {
        let meta_text =
            fs::read_to_string(dir.join("meta.json")).map_err(|error| error.to_string())?;
        let meta: ProfileMeta =
            serde_json::from_str(&meta_text).map_err(|error| error.to_string())?;
        let yaml_path = dir.join("profile.yaml");
        let size_bytes = fs::metadata(&yaml_path).map(|meta| meta.len()).unwrap_or(0);
        if !yaml_path.is_file() {
            return Err("profile.yaml missing".into());
        }
        Ok(ProfileSummary {
            id: meta.id,
            name: meta.name,
            source: meta.source,
            updated_at: meta.updated_at,
            size_bytes,
            has_last_good: dir.join("last-good.yaml").is_file(),
        })
    }

    pub fn profile_path(&self, id: &str) -> Result<PathBuf, String> {
        validate_profile_id(id)?;
        Ok(self.profiles_dir.join(id).join("profile.yaml"))
    }

    pub fn load_yaml(&self, id: &str) -> Result<String, String> {
        let path = self.profile_path(id)?;
        fs::read_to_string(&path)
            .map_err(|error| format!("无法读取配置档案 {}：{error}", path.display()))
    }

    pub fn create_default(&self) -> Result<ProfileSummary, String> {
        self.write_new_profile("默认配置", "default", &sample_profile_yaml())
    }

    pub fn import_profile(&self, name: &str, yaml: &str) -> Result<ProfileSummary, String> {
        validate_profile_yaml(yaml)?;
        let raw_name = name.trim();
        let name = if raw_name.is_empty() {
            "导入的配置"
        } else {
            raw_name
        };
        if name.chars().count() > 80 {
            return Err("配置名称不能超过 80 个字符".into());
        }
        let existing: HashSet<String> = self.list_profiles().into_iter().map(|p| p.name).collect();
        let mut unique = name.to_string();
        let mut suffix = 2;
        while existing.contains(&unique) {
            unique = format!("{name} ({suffix})");
            suffix += 1;
        }
        self.write_new_profile(&unique, "manual", yaml)
    }

    fn write_new_profile(
        &self,
        name: &str,
        source: &str,
        yaml: &str,
    ) -> Result<ProfileSummary, String> {
        let id = uuid::Uuid::new_v4().to_string();
        let dir = self.profiles_dir.join(&id);
        create_private_dir(&dir).map_err(|error| format!("无法创建配置档案目录：{error}"))?;
        let updated_at = unix_secs();
        let meta = ProfileMeta {
            schema_version: 1,
            id: id.clone(),
            name: name.to_string(),
            source: source.to_string(),
            updated_at,
        };
        let meta_bytes = serde_json::to_vec_pretty(&meta).map_err(|error| error.to_string())?;
        atomic_write(&dir.join("profile.yaml"), yaml.as_bytes(), true)
            .map_err(|error| format!("无法保存配置档案：{error}"))?;
        atomic_write(&dir.join("meta.json"), &meta_bytes, true)
            .map_err(|error| format!("无法保存配置元数据：{error}"))?;
        Ok(ProfileSummary {
            id,
            name: name.to_string(),
            source: source.to_string(),
            updated_at,
            size_bytes: yaml.len() as u64,
            has_last_good: false,
        })
    }

    /// Save the last profile that started successfully. Used for one-click
    /// recovery from the profiles page.
    pub fn remember_last_good(&self, id: &str) -> Result<(), String> {
        let dir = self.profile_dir(id)?;
        let yaml = fs::read(dir.join("profile.yaml"))
            .map_err(|error| format!("无法读取当前配置：{error}"))?;
        atomic_write(&dir.join("last-good.yaml"), &yaml, true)
            .map_err(|error| format!("无法备份可用配置：{error}"))
    }

    pub fn restore_last_good(&self, id: &str) -> Result<bool, String> {
        let dir = self.profile_dir(id)?;
        let backup = dir.join("last-good.yaml");
        let Ok(bytes) = fs::read(&backup) else {
            return Ok(false);
        };
        let text = String::from_utf8_lossy(&bytes);
        validate_profile_yaml(&text)?;
        let broken = dir.join("profile.broken.yaml");
        let current = dir.join("profile.yaml");
        if current.is_file() {
            let _ = fs::copy(&current, &broken);
        }
        atomic_write(&current, &bytes, true)
            .map_err(|error| format!("无法恢复上次可用配置：{error}"))?;
        Ok(true)
    }

    pub fn has_last_good(&self, id: &str) -> bool {
        self.profile_dir(id)
            .map(|dir| dir.join("last-good.yaml").is_file())
            .unwrap_or(false)
    }

    pub fn delete_profile(&self, id: &str) -> Result<(), String> {
        let dir = self.profile_dir(id)?;
        if !dir.is_dir() {
            return Err("配置档案不存在".into());
        }
        fs::remove_dir_all(&dir).map_err(|error| format!("无法删除配置档案：{error}"))
    }

    fn profile_dir(&self, id: &str) -> Result<PathBuf, String> {
        validate_profile_id(id)?;
        Ok(self.profiles_dir.join(id))
    }
}

pub fn validate_profile_id(id: &str) -> Result<(), String> {
    if id.is_empty()
        || id.len() > 80
        || !id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
    {
        return Err("非法的配置档案标识".into());
    }
    Ok(())
}

/// Holds an exclusive per-user lock for the lifetime of the desktop process so
/// a second launch cannot start a second proxy kernel.
pub struct InstanceLock {
    _file: File,
}

pub fn acquire_instance_lock(root: &Path) -> Result<InstanceLock, String> {
    create_private_dir(root).map_err(|error| format!("无法创建应用数据目录：{error}"))?;
    let path = root.join("desktop.lock");
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|error| format!("无法打开实例锁：{error}"))?;
    match file.try_lock() {
        Ok(()) => {
            let _ = file.set_len(0);
            let _ = file.write_all(format!("{}\n", std::process::id()).as_bytes());
            let _ = file.sync_data();
            Ok(InstanceLock { _file: file })
        }
        Err(TryLockError::WouldBlock) => {
            Err("Meow Desktop 已经在运行（同一数据目录只允许一个实例）。".to_string())
        }
        Err(TryLockError::Error(error)) => Err(format!("无法锁定实例：{error}")),
    }
}

fn unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn create_private_dir(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn atomic_write(path: &Path, bytes: &[u8], private: bool) -> io::Result<()> {
    #[cfg(not(unix))]
    let _ = private;
    if let Some(parent) = path.parent() {
        create_private_dir(parent)?;
    }
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("file");
    let tmp = path.with_file_name(format!(".{file_name}.{}.tmp", std::process::id()));
    let mut options = OpenOptions::new();
    options.create(true).truncate(true).write(true);
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
    }
    fs::rename(&tmp, path)?;
    Ok(())
}

/// Choose a free loopback port for a brand-new starter profile. This is only a
/// hint; the kernel remains the authority on whether a port can be bound.
pub fn pick_free_port() -> u16 {
    std::net::TcpListener::bind(("127.0.0.1", 0))
        .ok()
        .and_then(|listener| listener.local_addr().ok())
        .map(|addr| addr.port())
        .unwrap_or(7890)
}

pub fn sample_profile_yaml() -> String {
    sample_profile_yaml_with_port(pick_free_port())
}

pub fn sample_profile_yaml_with_port(port: u16) -> String {
    format!(
        "# Meow Desktop starter profile\n\
         # Local-only proxy. Edit or import a Clash/meow YAML profile to add nodes.\n\
         mixed-port: {port}\n\
         allow-lan: false\n\
         mode: rule\n\
         log-level: info\n\
         ipv6: false\n\
         proxies: []\n\
         proxy-groups: []\n\
         rules:\n\
           - MATCH,DIRECT\n"
    )
}

const BLOCKED_KEYS: &[(&str, &str)] = &[
    ("script", "MVP 暂不支持 Surge 脚本（script）"),
    ("module", "MVP 暂不支持模块（module）"),
    ("mitm", "MVP 暂不支持 MITM"),
    ("tun", "MVP 暂不支持 TUN，请使用 mixed-port 本地代理"),
    ("listeners", "MVP 暂不支持自定义 listeners"),
    ("http-capture", "MVP 暂不支持 HTTP Capture"),
    (
        "external-controller-tls",
        "MVP 不允许开启额外的 TLS 控制端口",
    ),
    (
        "external-controller-unix",
        "MVP 不允许开启额外的 Unix 控制端点",
    ),
    (
        "external-controller-pipe",
        "MVP 不允许开启额外的命名管道控制端点",
    ),
    ("external-ui-url", "MVP 不自动下载外部界面"),
    ("external-ui", "MVP 不使用外部界面"),
    (
        "redir-port",
        "MVP 仅支持本地 HTTP/SOCKS 代理，不支持 redir-port",
    ),
    (
        "tproxy-port",
        "MVP 仅支持本地 HTTP/SOCKS 代理，不支持 tproxy-port",
    ),
];

fn value_is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Sequence(items) => items.is_empty(),
        Value::Mapping(items) => items.is_empty(),
        Value::String(text) => text.trim().is_empty(),
        _ => false,
    }
}

fn mapping_get<'a>(map: &'a serde_yaml::Mapping, key: &str) -> Option<&'a Value> {
    map.get(Value::String(key.to_string()))
}

fn parse_port(map: &serde_yaml::Mapping, key: &str) -> Result<u16, String> {
    let Some(value) = mapping_get(map, key) else {
        return Ok(0);
    };
    if value.is_null() {
        return Ok(0);
    }
    let port = value
        .as_u64()
        .filter(|port| *port <= u16::MAX as u64)
        .ok_or_else(|| format!("{key} 必须是 0–65535 的整数"))?;
    Ok(port as u16)
}

/// Validate an imported YAML profile for the local-proxy MVP.
///
/// This is intentionally stricter than the kernel's full parser: execution
/// surfaces such as Surge scripts, modules, MITM, TUN, custom listeners and
/// extra control endpoints are rejected until a later, explicit opt-in.
pub fn validate_profile_yaml(yaml: &str) -> Result<ProfilePreview, String> {
    if yaml.trim().is_empty() {
        return Err("配置内容为空".into());
    }
    let root: Value =
        serde_yaml::from_str(yaml).map_err(|error| format!("YAML 解析失败：{error}"))?;
    let map = root
        .as_mapping()
        .ok_or_else(|| "配置根节点必须是一个 YAML 映射".to_string())?;

    for (key, message) in BLOCKED_KEYS {
        if let Some(value) = mapping_get(map, key)
            && !value_is_empty(value)
        {
            return Err((*message).to_string());
        }
    }

    let mixed_port = parse_port(map, "mixed-port")?;
    let http_port = parse_port(map, "port")?;
    let socks_port = parse_port(map, "socks-port")?;
    if mixed_port == 0 && http_port == 0 && socks_port == 0 {
        return Err(
            "MVP 需要至少一个本地代理端口：mixed-port、port 或 socks-port（1–65535）".into(),
        );
    }

    let mode = match mapping_get(map, "mode") {
        None | Some(Value::Null) => "rule".to_string(),
        Some(Value::String(text)) => {
            let normalized = text.to_ascii_lowercase();
            if !matches!(normalized.as_str(), "rule" | "global" | "direct") {
                return Err("mode 只能是 rule、global 或 direct".into());
            }
            normalized
        }
        Some(_) => return Err("mode 必须是字符串（rule / global / direct）".into()),
    };

    let allow_lan = match mapping_get(map, "allow-lan") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => return Err("allow-lan 必须是 true 或 false".into()),
    };

    let proxy_count = count_sequence(map, "proxies")?;
    let group_count = count_sequence(map, "proxy-groups")?;
    let rule_count = count_sequence(map, "rules")?;

    let dns_enabled = match mapping_get(map, "dns") {
        None | Some(Value::Null) => false,
        Some(Value::Mapping(dns)) => mapping_get(dns, "enable")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        Some(_) => return Err("dns 必须是一个映射".into()),
    };

    let mut warnings = Vec::new();
    if allow_lan {
        warnings.push(
            "allow-lan: true，会允许局域网设备使用本机代理，请确认网络环境可信。".to_string(),
        );
    }
    if let Some(Value::String(bind)) = mapping_get(map, "bind-address")
        && allow_lan
        && !(bind.starts_with("127.") || bind == "::1" || bind == "localhost")
    {
        warnings.push(format!(
            "bind-address 为 {bind}，代理端口可能暴露到局域网。"
        ));
    }
    if mapping_get(map, "external-controller").is_some() {
        warnings.push(
            "external-controller 会被桌面端覆盖为随机回环端口，配置中的值不会生效。".to_string(),
        );
    }

    Ok(ProfilePreview {
        mixed_port,
        http_port,
        socks_port,
        mode,
        allow_lan,
        proxy_count,
        group_count,
        rule_count,
        dns_enabled,
        warnings,
    })
}

fn count_sequence(map: &serde_yaml::Mapping, key: &str) -> Result<usize, String> {
    match mapping_get(map, key) {
        None | Some(Value::Null) => Ok(0),
        Some(Value::Sequence(items)) => Ok(items.len()),
        Some(_) => Err(format!("{key} 必须是列表")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starter_profile_is_valid() {
        let preview = validate_profile_yaml(&sample_profile_yaml_with_port(7890)).unwrap();
        assert_eq!(preview.mixed_port, 7890);
        assert_eq!(preview.mode, "rule");
        assert_eq!(preview.rule_count, 1);
        assert!(!preview.allow_lan);
    }

    #[test]
    fn dangerous_sections_are_rejected() {
        for (key, value) in [
            ("script", "[{script-path: a.js}]"),
            ("module", "[https://example.invalid/a.sgmodule]"),
            ("mitm", "{hostname: [example.org]}"),
            ("tun", "{enable: true}"),
            ("listeners", "[{type: http, port: 18080}]"),
            ("external-controller-tls", "127.0.0.1:9443"),
            ("external-ui-url", "https://example.invalid/ui.zip"),
        ] {
            let yaml = format!("mixed-port: 7890\n{key}: {value}\n");
            assert!(
                validate_profile_yaml(&yaml).is_err(),
                "{key} must be rejected"
            );
        }
    }

    #[test]
    fn requires_a_local_proxy_port() {
        assert!(validate_profile_yaml("mode: rule\nrules: [MATCH,DIRECT]\n").is_err());
        let preview =
            validate_profile_yaml("port: 8080\nmode: direct\nrules: [MATCH,DIRECT]\n").unwrap();
        assert_eq!(preview.http_port, 8080);
        assert_eq!(preview.mode, "direct");
    }

    #[test]
    fn invalid_yaml_mode_and_types_fail() {
        assert!(validate_profile_yaml("mixed-port: [oops").is_err());
        assert!(validate_profile_yaml("mixed-port: 7890\nmode: weird\n").is_err());
        assert!(validate_profile_yaml("mixed-port: 70000\n").is_err());
        assert!(validate_profile_yaml("mixed-port: 7890\nallow-lan: maybe\n").is_err());
    }

    #[test]
    fn allow_lan_produces_warning() {
        let preview =
            validate_profile_yaml("mixed-port: 7890\nallow-lan: true\nbind-address: 0.0.0.0\n")
                .unwrap();
        assert!(preview.allow_lan);
        assert!(!preview.warnings.is_empty());
    }

    #[test]
    fn profile_roundtrip_storage() {
        let root = std::env::temp_dir().join(format!(
            "meow-desktop-profile-test-{}",
            uuid::Uuid::new_v4()
        ));
        let store = ProfileStore::new(&root);
        let mut settings = SettingsFile::default();
        let profiles = store.ensure_initialized(&mut settings).unwrap();
        assert_eq!(profiles.len(), 1);
        assert_eq!(
            settings.active_profile.as_deref(),
            Some(profiles[0].id.as_str())
        );

        let imported = store
            .import_profile(
                "测试配置",
                "mixed-port: 18080\nmode: direct\nrules:\n  - MATCH,DIRECT\n",
            )
            .unwrap();
        assert_eq!(imported.name, "测试配置");
        assert_eq!(store.list_profiles().len(), 2);
        let yaml = store.load_yaml(&imported.id).unwrap();
        assert!(yaml.contains("18080"));

        store.remember_last_good(&imported.id).unwrap();
        assert!(store.has_last_good(&imported.id));
        // A later edit that breaks startup can be rolled back to the backup.
        fs::write(
            store.profile_path(&imported.id).unwrap(),
            "mixed-port: 18081\nmode: direct\n",
        )
        .unwrap();
        assert!(store.restore_last_good(&imported.id).unwrap());
        assert!(store.load_yaml(&imported.id).unwrap().contains("18080"));
        store.delete_profile(&imported.id).unwrap();
        assert_eq!(store.list_profiles().len(), 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn instance_lock_is_exclusive() {
        let root =
            std::env::temp_dir().join(format!("meow-desktop-lock-test-{}", uuid::Uuid::new_v4()));
        let first = acquire_instance_lock(&root).unwrap();
        assert!(acquire_instance_lock(&root).is_err());
        drop(first);
        let second = acquire_instance_lock(&root).unwrap();
        drop(second);
        let _ = fs::remove_dir_all(&root);
    }
}
