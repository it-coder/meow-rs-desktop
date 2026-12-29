//! Regression test for a real-world Clash profile shape:
//! - separate `port` (HTTP) and `socks-port` (no `mixed-port`)
//! - capitalized `mode: Rule`
//! - lowercase group type `select` and DIRECT as a group member
//! - GEOSITE / GEOIP rules that require bundled geodata

use meow_desktop_core::{
    Command, CoreEvent, CorePhase, DesktopCore, DesktopPaths, ProxyPhase,
    SimulatedSystemProxyBackend, SystemProxyBackend, pick_free_port, resolve_core_binary,
};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::time::timeout;

async fn wait_for<F>(
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<CoreEvent>,
    seconds: u64,
    mut predicate: F,
) -> meow_desktop_core::AppSnapshot
where
    F: FnMut(&meow_desktop_core::AppSnapshot) -> bool,
{
    timeout(Duration::from_secs(seconds), async {
        loop {
            match rx.recv().await {
                Some(CoreEvent::Snapshot(snapshot)) if predicate(&snapshot) => {
                    return (*snapshot).clone();
                }
                Some(_) => {}
                None => panic!("core event channel closed"),
            }
        }
    })
    .await
    .expect("timed out waiting for snapshot")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn imported_clash_profile_with_split_ports_and_geodata_is_usable() {
    let binary = resolve_core_binary();
    if !binary.is_file() {
        eprintln!(
            "skipping Clash-profile test: {} is missing; build meow first",
            binary.display()
        );
        return;
    }
    let root =
        std::env::temp_dir().join(format!("meow-desktop-clash-test-{}", uuid::Uuid::new_v4()));
    let paths = DesktopPaths::at(&root, &binary);
    let backend: Arc<dyn SystemProxyBackend> = Arc::new(SimulatedSystemProxyBackend::new());
    let (handle, mut rx) = DesktopCore::spawn_with_proxy_backend(paths.clone(), backend);
    let initial = wait_for(&mut rx, 40, |snapshot| {
        snapshot.core.phase == CorePhase::Running
    })
    .await;
    assert_eq!(initial.profiles.len(), 1);
    assert_eq!(initial.proxy.phase, ProxyPhase::Off);

    let http_port = pick_free_port();
    let mut socks_port = pick_free_port();
    while socks_port == http_port {
        socks_port = pick_free_port();
    }
    let yaml = format!(
        r#"---
port: {http_port}
socks-port: {socks_port}
allow-lan: false
mode: Rule
ipv6: true
log-level: error
unified-delay: true
tcp-concurrent: true
external-controller: 127.0.0.1:9091
dns:
  enable: true
  ipv6: true
  enhanced-mode: fake-ip
  fake-ip-range: 198.18.0.1/16
  default-nameserver:
    - 223.5.5.5
  nameserver:
    - 223.5.5.5
proxies:
  - name: "Local SS"
    type: ss
    server: 127.0.0.1
    port: 9
    cipher: aes-128-gcm
    password: "test-password"
proxy-groups:
  - name: "Proxy"
    type: select
    proxies:
      - "Local SS"
      - DIRECT
rules:
  - DOMAIN,example.test,Proxy
  - GEOSITE,cn,DIRECT
  - GEOIP,CN,Proxy
  - MATCH,Proxy
"#
    );
    handle.send(Command::ImportProfile {
        name: "clash-style.yml".into(),
        yaml,
    });
    let imported = wait_for(&mut rx, 5, |snapshot| snapshot.profiles.len() == 2).await;
    let profile_id = imported
        .profiles
        .iter()
        .find(|profile| profile.name == "clash-style.yml")
        .expect("imported profile listed")
        .id
        .clone();
    let started = Instant::now();
    handle.send(Command::ActivateProfile(profile_id.clone()));
    let running = wait_for(&mut rx, 40, |snapshot| {
        matches!(snapshot.core.phase, CorePhase::Running | CorePhase::Faulted)
            && snapshot.active_profile.as_deref() == Some(profile_id.as_str())
    })
    .await;
    assert_eq!(
        running.core.phase,
        CorePhase::Running,
        "kernel failed to start: {:?}",
        running.core.message
    );
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "bundled geodata should avoid GitHub downloads; startup took {:?}",
        started.elapsed()
    );

    let config = running.config.as_ref().expect("config snapshot");
    assert_eq!(config.mode, "rule");
    assert_eq!(running.proxy.phase, ProxyPhase::Off);
    assert_eq!(config.mixed_port, 0, "profile has no mixed-port");
    assert_eq!(
        config.http_port, http_port,
        "HTTP port is visible to the UI"
    );
    assert_eq!(
        config.socks_port, socks_port,
        "SOCKS port is visible to the UI"
    );

    let proxy_group = running
        .groups
        .iter()
        .find(|group| group.name == "Proxy")
        .expect("lowercase select group is shown on the proxy page");
    assert!(
        proxy_group.is_selector(),
        "kernel reports group type Selector"
    );
    assert!(proxy_group.all.iter().any(|member| member == "Local SS"));
    assert!(proxy_group.all.iter().any(|member| member == "DIRECT"));
    assert!(
        running
            .proxies
            .iter()
            .any(|node| node.name == "Local SS" && node.kind == "Shadowsocks"),
        "imported node is available for selection and delay tests"
    );
    assert!(
        running.rules.len() >= 4,
        "GEOSITE/GEOIP rules are loaded with bundled geodata"
    );

    let pid = running.core.pid.expect("kernel pid");
    #[cfg(not(unix))]
    let _ = pid;
    handle.send(Command::StopCore);
    let stopped = wait_for(&mut rx, 12, |snapshot| {
        snapshot.core.phase == CorePhase::Stopped
    })
    .await;
    assert!(stopped.config.is_none());
    #[cfg(unix)]
    {
        let alive = unsafe { libc_kill(pid as i32, 0) == 0 };
        assert!(!alive, "sidecar pid {pid} must be gone after stop");
    }
    assert!(handle.shutdown_blocking(Duration::from_secs(4)));
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
unsafe fn libc_kill(pid: i32, signal: i32) -> i32 {
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    unsafe { kill(pid, signal) }
}
