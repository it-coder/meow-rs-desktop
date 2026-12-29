//! A configured listener port that is already occupied must be surfaced as a
//! visible startup warning instead of silently producing a "running" proxy
//! with a dead endpoint.

use meow_desktop_core::{
    Command, CoreEvent, CorePhase, DesktopCore, DesktopPaths, SimulatedSystemProxyBackend,
    SystemProxyBackend, resolve_core_binary,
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
async fn occupied_http_port_is_reported_as_a_warning() {
    let binary = resolve_core_binary();
    if !binary.is_file() {
        eprintln!(
            "skipping port-conflict test: {} is missing; build meow first",
            binary.display()
        );
        return;
    }
    let occupied = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = occupied.local_addr().unwrap().port();
    let root = std::env::temp_dir().join(format!(
        "meow-desktop-port-conflict-{}",
        uuid::Uuid::new_v4()
    ));
    let paths = DesktopPaths::at(&root, &binary);
    let backend: Arc<dyn SystemProxyBackend> = Arc::new(SimulatedSystemProxyBackend::new());
    let (handle, mut rx) = DesktopCore::spawn_with_proxy_backend(paths, backend);
    wait_for(&mut rx, 40, |snapshot| {
        snapshot.core.phase == CorePhase::Running
    })
    .await;
    handle.send(Command::ImportProfile {
        name: "occupied-port".into(),
        yaml: format!("port: {port}\nallow-lan: false\nmode: rule\nrules:\n  - MATCH,DIRECT\n"),
    });
    let imported = wait_for(&mut rx, 5, |snapshot| snapshot.profiles.len() == 2).await;
    let id = imported
        .profiles
        .iter()
        .find(|profile| profile.name == "occupied-port")
        .unwrap()
        .id
        .clone();
    handle.send(Command::ActivateProfile(id.clone()));
    let running = wait_for(&mut rx, 60, |snapshot| {
        matches!(snapshot.core.phase, CorePhase::Running | CorePhase::Faulted)
            && snapshot.active_profile.as_deref() == Some(id.as_str())
    })
    .await;
    assert_eq!(
        running.core.phase,
        CorePhase::Running,
        "meow keeps the controller up when one listener fails: {:?}",
        running.core.message
    );
    assert_eq!(running.config.as_ref().unwrap().http_port, port);
    assert!(
        running
            .startup_warnings
            .iter()
            .any(|line| line.contains("listener 'http'") && line.contains("failed")),
        "bind failure is exposed to the overview: {:?}",
        running.startup_warnings
    );
    handle.send(Command::StopCore);
    wait_for(&mut rx, 12, |snapshot| {
        snapshot.core.phase == CorePhase::Stopped
    })
    .await;
    assert!(handle.shutdown_blocking(Duration::from_secs(4)));
    drop(occupied);
    let _ = std::fs::remove_dir_all(&root);
}
