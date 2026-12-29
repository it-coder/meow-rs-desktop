//! Meow Desktop headless core.
//!
//! The crate owns configuration profiles, a supervised `meow` sidecar process
//! and the authenticated loopback API/WebSocket sessions. It has no GPUI or
//! windowing dependency so every lifecycle path can be tested headlessly.

mod api;
mod profile;
mod runtime;
mod system_proxy;
mod types;

pub use api::{ApiClient, ApiError, DEFAULT_DELAY_URL};
pub use profile::{
    DesktopPaths, GEODATA_FILES, InstanceLock, ProfileStore, SettingsFile, acquire_instance_lock,
    pick_free_port, resolve_core_binary, resolve_geodata_dir, sample_profile_yaml,
    sample_profile_yaml_with_port, seed_geodata, validate_profile_yaml,
};
pub use runtime::{DesktopCore, DesktopHandle, ShutdownToken, mode_label};
#[cfg(target_os = "linux")]
pub use system_proxy::LinuxGnomeSystemProxyBackend;
#[cfg(target_os = "macos")]
pub use system_proxy::MacOsSystemProxyBackend;
#[cfg(target_os = "windows")]
pub use system_proxy::WindowsSystemProxyBackend;
pub use system_proxy::{
    DEFAULT_BYPASS_DOMAINS, PROXY_STATE_FILE, ProxyDisableOutcome, ProxyEnableOutcome,
    ProxySetting, SYSTEM_PROXY_HOST, ServiceProxyDesired, ServiceProxySnapshot,
    SimulatedSystemProxyBackend, SystemProxyBackend, SystemProxyController, SystemProxySnapshot,
    default_system_proxy_backend, merge_bypass, system_proxy_platform_label,
};
pub use types::*;
