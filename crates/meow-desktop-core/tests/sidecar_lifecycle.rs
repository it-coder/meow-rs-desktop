//! Integration tests against the real `meow` sidecar.
//!
//! The test skips with a clear message when the sidecar has not been built.
//! Build it with `cargo build -p meow-app --bin meow` inside `meow-rs` first.

use meow_desktop_core::{
    AppSnapshot, Command, CoreEvent, CorePhase, DesktopCore, DesktopPaths, NoticeLevel, ProxyPhase,
    SimulatedSystemProxyBackend, SystemProxyBackend, pick_free_port, resolve_core_binary,
};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::timeout;

async fn wait_phase(
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<CoreEvent>,
    wanted: CorePhase,
    seconds: u64,
) -> AppSnapshot {
    timeout(Duration::from_secs(seconds), async {
        loop {
            match rx.recv().await {
                Some(CoreEvent::Snapshot(snapshot)) if snapshot.core.phase == wanted => {
                    return (*snapshot).clone();
                }
                Some(_) => {}
                None => panic!("core event channel closed"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for core phase {wanted:?}"))
}

async fn wait_for<F>(
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<CoreEvent>,
    seconds: u64,
    mut predicate: F,
) -> AppSnapshot
where
    F: FnMut(&AppSnapshot) -> bool,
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
    .expect("timed out waiting for snapshot predicate")
}

async fn wait_notice(
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<CoreEvent>,
    title: &str,
    seconds: u64,
) -> meow_desktop_core::Notice {
    timeout(Duration::from_secs(seconds), async {
        loop {
            if let Some(CoreEvent::Notice(notice)) = rx.recv().await
                && notice.title == title
            {
                return notice;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for notice {title}"))
}

fn simulated_proxy() -> Arc<dyn SystemProxyBackend> {
    Arc::new(SimulatedSystemProxyBackend::new())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn kernel_autostarts_and_stays_resident_across_stop_start_and_profiles() {
    let binary = resolve_core_binary();
    if !binary.is_file() {
        eprintln!(
            "skipping real-sidecar test: {} is missing; build meow first",
            binary.display()
        );
        return;
    }
    let root = std::env::temp_dir().join(format!(
        "meow-desktop-lifecycle-test-{}",
        uuid::Uuid::new_v4()
    ));
    let paths = DesktopPaths::at(&root, &binary);
    let (handle, mut rx) = DesktopCore::spawn_with_proxy_backend(paths.clone(), simulated_proxy());

    // No StartCore command is sent: the kernel is a resident service and must
    // become ready (with all proxies/groups) on its own.
    let initial = wait_phase(&mut rx, CorePhase::Running, 40).await;
    assert_eq!(
        initial.profiles.len(),
        1,
        "first run creates a starter profile"
    );
    assert!(initial.active_profile.is_some());
    assert!(
        initial.config.is_some(),
        "auto-started kernel loaded config"
    );
    assert!(
        !initial.proxies.is_empty(),
        "proxy groups are available at launch"
    );
    assert!(!initial.rules.is_empty());
    assert_eq!(
        initial.proxy.phase,
        ProxyPhase::Off,
        "system proxy is off by default while the kernel is already running"
    );
    for name in ["Country.mmdb", "GeoLite2-ASN.mmdb", "geosite.dat"] {
        assert!(
            paths.core_home().join(name).is_file(),
            "bundled geodata {name} is seeded into the kernel home"
        );
    }
    let first_pid = initial.core.pid.expect("kernel pid");

    // Unsafe execution surfaces are rejected before anything is written.
    handle.send(Command::ImportProfile {
        name: "must-fail".into(),
        yaml: "mixed-port: 18080\nscript:\n  - script-path: probe.js\n".into(),
    });
    let notice = wait_notice(&mut rx, "导入失败", 5).await;
    assert_eq!(notice.level, NoticeLevel::Error);

    // Import a valid profile with a distinct listener and mode. Activating it
    // while the resident kernel runs must restart it with the new settings.
    let imported_port = pick_free_port();
    handle.send(Command::ImportProfile {
        name: "E2E global".into(),
        yaml: format!(
            "mixed-port: {imported_port}\nmode: global\nallow-lan: false\nrules:\n  - MATCH,DIRECT\n"
        ),
    });
    let imported = wait_for(&mut rx, 5, |snapshot| snapshot.profiles.len() == 2).await;
    let imported_id = imported
        .profiles
        .iter()
        .find(|profile| profile.name == "E2E global")
        .expect("imported profile is listed")
        .id
        .clone();
    let default_id = imported
        .profiles
        .iter()
        .find(|profile| profile.id != imported_id)
        .expect("starter profile remains")
        .id
        .clone();

    handle.send(Command::ActivateProfile(imported_id.clone()));
    let running = wait_for(&mut rx, 40, |snapshot| {
        snapshot.core.phase == CorePhase::Running
            && snapshot.active_profile.as_deref() == Some(imported_id.as_str())
            && snapshot
                .config
                .as_ref()
                .is_some_and(|config| config.mixed_port == imported_port)
    })
    .await;
    let config = running.config.as_ref().expect("config snapshot");
    let pid = running.core.pid.expect("kernel pid");
    assert_ne!(pid, first_pid, "profile switch starts a fresh kernel");
    assert_eq!(config.mode, "global", "the imported mode is used");
    assert_eq!(config.mixed_port, imported_port);
    assert!(!config.allow_lan);
    #[cfg(unix)]
    {
        let old_alive = unsafe { libc_kill(first_pid as i32, 0) == 0 };
        assert!(
            !old_alive,
            "old sidecar pid {first_pid} must be gone after profile switch"
        );
    }
    assert_eq!(running.proxy.phase, ProxyPhase::Off);

    // Explicit stop/start remains available for maintenance and tests.
    handle.send(Command::StopCore);
    let stopped = wait_phase(&mut rx, CorePhase::Stopped, 12).await;
    assert!(stopped.config.is_none());
    assert!(stopped.proxies.is_empty());
    #[cfg(unix)]
    {
        let alive = unsafe { libc_kill(pid as i32, 0) == 0 };
        assert!(!alive, "sidecar pid {pid} must not survive StopCore");
    }
    handle.send(Command::StartCore);
    let restarted = wait_for(&mut rx, 40, |snapshot| {
        snapshot.core.phase == CorePhase::Running
            && snapshot
                .config
                .as_ref()
                .is_some_and(|config| config.mixed_port == imported_port)
    })
    .await;
    assert_ne!(
        restarted.core.pid.expect("restarted pid"),
        pid,
        "explicit StopCore/StartCore starts a new process"
    );

    // Switch back to the default profile while running.
    handle.send(Command::ActivateProfile(default_id.clone()));
    let switched = wait_for(&mut rx, 40, |snapshot| {
        snapshot.core.phase == CorePhase::Running
            && snapshot.active_profile.as_deref() == Some(default_id.as_str())
    })
    .await;
    let new_pid = switched.core.pid.expect("new kernel pid");
    #[cfg(not(unix))]
    let _ = new_pid;
    let new_config = switched.config.as_ref().expect("new config snapshot");
    assert_eq!(new_config.mode, "rule");
    assert!(
        switched
            .profiles
            .iter()
            .any(|profile| profile.id == imported_id)
    );
    handle.send(Command::StopCore);
    let stopped = wait_phase(&mut rx, CorePhase::Stopped, 12).await;
    assert!(stopped.config.is_none());
    #[cfg(unix)]
    {
        let alive = unsafe { libc_kill(new_pid as i32, 0) == 0 };
        assert!(!alive, "sidecar pid {new_pid} must not survive StopCore");
    }

    let leftover: Vec<_> = std::fs::read_dir(paths.runtime_root())
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().to_string())
                .collect()
        })
        .unwrap_or_default();
    assert!(
        leftover.is_empty(),
        "runtime instance directories are cleaned: {leftover:?}"
    );

    assert!(handle.shutdown_blocking(Duration::from_secs(8)));
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancels_autostart_while_launch_is_still_pending() {
    use std::os::unix::fs::PermissionsExt;

    let binary = resolve_core_binary();
    if !binary.is_file() {
        eprintln!(
            "skipping real-sidecar cancellation test: {} is missing",
            binary.display()
        );
        return;
    }
    let root =
        std::env::temp_dir().join(format!("meow-desktop-cancel-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let wrapper = root.join("slow-meow.sh");
    std::fs::write(
        &wrapper,
        format!("#!/bin/sh\nsleep 3\nexec '{}' \"$@\"\n", binary.display()),
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    let paths = DesktopPaths::at(root.join("data"), &wrapper);
    let (handle, mut rx) = DesktopCore::spawn_with_proxy_backend(paths.clone(), simulated_proxy());

    // Automatic startup is already pending; StopCore during Starting cancels it.
    let starting = wait_phase(&mut rx, CorePhase::Starting, 5).await;
    assert!(starting.config.is_none());
    handle.send(Command::StopCore);
    let stopped = wait_phase(&mut rx, CorePhase::Stopped, 10).await;
    assert!(stopped.config.is_none());
    assert!(stopped.core.pid.is_none());
    // Give the wrapper's delayed exec a chance to fire: it must have been
    // killed before a real meow could start.
    tokio::time::sleep(Duration::from_secs(4)).await;
    let leftover: Vec<_> = std::fs::read_dir(paths.runtime_root())
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().to_string())
                .collect()
        })
        .unwrap_or_default();
    assert!(
        leftover.is_empty(),
        "cancelled launch leaves no runtime instance: {leftover:?}"
    );
    assert!(handle.shutdown_blocking(Duration::from_secs(8)));
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
unsafe fn libc_kill(pid: i32, signal: i32) -> i32 {
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    unsafe { kill(pid, signal) }
}
