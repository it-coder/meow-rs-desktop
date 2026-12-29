//! End-to-end actor test for the always-on kernel + system-proxy switch:
//! toggling the proxy must never stop the kernel, groups stay visible when
//! the proxy is off, and a profile switch while enabled restores/reapplies
//! the system proxy with the new listener ports.

use meow_desktop_core::{
    Command, CoreEvent, CorePhase, DesktopCore, DesktopPaths, ProxyEndpoints, ProxyPhase,
    SimulatedSystemProxyBackend, SystemProxyBackend, SystemProxyController, pick_free_port,
    resolve_core_binary,
};
use std::sync::Arc;
use std::time::Duration;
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
async fn proxy_switch_keeps_kernel_running_and_groups_visible() {
    let binary = resolve_core_binary();
    if !binary.is_file() {
        eprintln!(
            "skipping proxy-switch test: {} is missing; build meow first",
            binary.display()
        );
        return;
    }
    let simulated = Arc::new(SimulatedSystemProxyBackend::new());
    let before = simulated.current();
    let backend: Arc<dyn SystemProxyBackend> = simulated.clone();
    let root = std::env::temp_dir().join(format!(
        "meow-desktop-proxy-switch-{}",
        uuid::Uuid::new_v4()
    ));
    let paths = DesktopPaths::at(&root, &binary);
    let (handle, mut rx) = DesktopCore::spawn_with_proxy_backend(paths, backend);

    let idle = wait_for(&mut rx, 40, |snapshot| {
        snapshot.core.phase == CorePhase::Running
    })
    .await;
    assert_eq!(idle.proxy.phase, ProxyPhase::Off);
    assert!(
        !idle.groups.is_empty(),
        "groups visible before enabling proxy"
    );
    let original_pid = idle.core.pid.expect("kernel pid");
    let mixed_port = idle.config.as_ref().unwrap().mixed_port;
    assert!(mixed_port > 0);

    handle.send(Command::EnableProxy);
    let enabled = wait_for(&mut rx, 10, |snapshot| {
        snapshot.proxy.phase == ProxyPhase::On
    })
    .await;
    assert_eq!(enabled.core.phase, CorePhase::Running);
    assert_eq!(
        enabled.core.pid,
        Some(original_pid),
        "proxy switch never restarts the kernel"
    );
    assert!(
        !enabled.groups.is_empty(),
        "groups remain visible while proxy is on"
    );
    assert_eq!(enabled.proxy.endpoints.http, Some(mixed_port));
    assert_eq!(enabled.proxy.endpoints.https, Some(mixed_port));
    assert_eq!(enabled.proxy.endpoints.socks, Some(mixed_port));
    assert_eq!(enabled.proxy.services, vec!["Wi-Fi", "Ethernet"]);
    let current = simulated.current();
    assert!(current[0].http.enabled);
    assert_eq!(current[0].http.port, mixed_port);
    assert_eq!(current[0].socks.port, mixed_port);
    assert!(current[0].bypass.contains(&"127.0.0.1".to_string()));

    handle.send(Command::DisableProxy);
    let disabled = wait_for(&mut rx, 10, |snapshot| {
        snapshot.proxy.phase == ProxyPhase::Off
    })
    .await;
    assert_eq!(disabled.core.phase, CorePhase::Running);
    assert_eq!(
        disabled.core.pid,
        Some(original_pid),
        "kernel stays resident on disable"
    );
    assert!(
        !disabled.groups.is_empty(),
        "groups stay visible after proxy is disabled"
    );
    assert!(!disabled.proxies.is_empty());
    assert_eq!(
        simulated.current(),
        before,
        "system proxy restored to snapshot"
    );

    // Enabling again and switching to a split-port profile while enabled must
    // restore the old proxy, restart the kernel on new ports, then reapply.
    handle.send(Command::EnableProxy);
    wait_for(&mut rx, 10, |snapshot| {
        snapshot.proxy.phase == ProxyPhase::On
    })
    .await;
    let mut socks_port = pick_free_port();
    let mut http_port = pick_free_port();
    while socks_port == http_port {
        socks_port = pick_free_port();
        http_port = pick_free_port();
    }
    handle.send(Command::ImportProfile {
        name: "split ports".into(),
        yaml: format!(
            "port: {http_port}\nsocks-port: {socks_port}\nmode: rule\nallow-lan: false\nrules:\n  - MATCH,DIRECT\n"
        ),
    });
    let imported = wait_for(&mut rx, 5, |snapshot| snapshot.profiles.len() == 2).await;
    let profile_id = imported
        .profiles
        .iter()
        .find(|profile| profile.name == "split ports")
        .unwrap()
        .id
        .clone();
    handle.send(Command::ActivateProfile(profile_id.clone()));
    let switched = wait_for(&mut rx, 40, |snapshot| {
        snapshot.core.phase == CorePhase::Running
            && snapshot.proxy.phase == ProxyPhase::On
            && snapshot.proxy.endpoints.http == Some(http_port)
            && snapshot.proxy.endpoints.socks == Some(socks_port)
    })
    .await;
    assert_eq!(
        switched.active_profile.as_deref(),
        Some(profile_id.as_str())
    );
    assert_ne!(
        switched.core.pid,
        Some(original_pid),
        "port change restarts the kernel while the proxy is re-applied"
    );
    assert!(!switched.groups.is_empty());
    let current = simulated.current();
    assert_eq!(current[0].http.port, http_port);
    assert_eq!(current[0].https.port, http_port);
    assert_eq!(current[0].socks.port, socks_port);

    handle.send(Command::DisableProxy);
    wait_for(&mut rx, 10, |snapshot| {
        snapshot.proxy.phase == ProxyPhase::Off
    })
    .await;
    assert_eq!(simulated.current(), before);

    // Quitting while enabled must restore the snapshot before shutdown.
    handle.send(Command::EnableProxy);
    wait_for(&mut rx, 10, |snapshot| {
        snapshot.proxy.phase == ProxyPhase::On
    })
    .await;
    assert!(simulated.current()[0].http.enabled);
    assert!(handle.shutdown_blocking(Duration::from_secs(8)));
    assert_eq!(
        simulated.current(),
        before,
        "shutdown restores the system proxy before stopping the kernel"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stale_system_proxy_snapshot_is_restored_at_startup() {
    let binary = resolve_core_binary();
    if !binary.is_file() {
        eprintln!(
            "skipping stale-proxy recovery test: {} is missing",
            binary.display()
        );
        return;
    }
    let root = std::env::temp_dir().join(format!(
        "meow-desktop-proxy-recover-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let simulated = Arc::new(SimulatedSystemProxyBackend::new());
    let before = simulated.current();
    let backend: Arc<dyn SystemProxyBackend> = simulated.clone();
    // Simulate a previous run that enabled the system proxy and crashed
    // before restoring it.
    let controller = SystemProxyController::new(backend.clone(), &root);
    controller
        .enable(&ProxyEndpoints {
            http: Some(18990),
            https: Some(18990),
            socks: Some(18990),
        })
        .unwrap();
    assert!(simulated.current()[0].http.enabled);
    assert!(root.join(meow_desktop_core::PROXY_STATE_FILE).is_file());

    let paths = DesktopPaths::at(&root, &binary);
    let (handle, mut rx) = DesktopCore::spawn_with_proxy_backend(paths, backend);
    let running = wait_for(&mut rx, 40, |snapshot| {
        snapshot.core.phase == CorePhase::Running
    })
    .await;
    assert_eq!(running.proxy.phase, ProxyPhase::Off);
    assert_eq!(
        simulated.current(),
        before,
        "startup restores a system proxy left behind by a crashed run"
    );
    assert!(!root.join(meow_desktop_core::PROXY_STATE_FILE).exists());
    assert!(handle.shutdown_blocking(Duration::from_secs(8)));
    let _ = std::fs::remove_dir_all(&root);
}
