#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod format;
mod import;
mod theme;
#[cfg(target_os = "macos")]
mod tray;

use app::AppView;
use gpui_kit::*;
use meow_desktop_core::{AppSnapshot, CoreEvent, CorePhase, CoreStatus, DesktopCore, DesktopPaths};

fn main() {
    let paths = DesktopPaths::discover().unwrap_or_else(|| {
        let fallback = std::env::temp_dir().join("meow-desktop-data");
        DesktopPaths::at(fallback, meow_desktop_core::resolve_core_binary())
    });
    let _instance_lock = match meow_desktop_core::acquire_instance_lock(&paths.root) {
        Ok(lock) => lock,
        Err(message) => {
            eprintln!("{message}");
            return;
        }
    };
    let (core, mut events) = DesktopCore::spawn(paths);
    install_signal_watcher(core.shutdown_token());

    // Wait for the first structural snapshot before building the view. This is
    // on the platform main thread (outside Tokio), and the actor always emits
    // an initial snapshot — including a Faulted one when startup cannot proceed.
    let mut initial = None;
    while let Some(event) = events.blocking_recv() {
        if let CoreEvent::Snapshot(snapshot) = event {
            initial = Some((*snapshot).clone());
            break;
        }
    }
    let initial = initial.unwrap_or_else(|| AppSnapshot {
        core: CoreStatus {
            phase: CorePhase::Faulted,
            message: Some("无法初始化后台核心，请查看终端输出。".to_string()),
            stderr_tail: Vec::new(),
            pid: None,
        },
        ..Default::default()
    });

    let application = gpui_kit::application().with_assets(gpui_kit::assets::Assets);
    #[cfg(target_os = "macos")]
    application.on_reopen(app::show_main_window);
    application.run(move |cx| {
        gpui_kit::init(cx);
        theme::install(cx);

        #[cfg(target_os = "macos")]
        let (tray, tray_actions) = {
            let (action_tx, action_rx) = tokio::sync::mpsc::unbounded_channel();
            let tray = match tray::TrayController::install(&initial, action_tx) {
                Ok(tray) => Some(tray),
                Err(error) => {
                    eprintln!("meow-desktop: 无法安装 macOS 菜单栏托盘：{error}");
                    None
                }
            };
            (tray, action_rx)
        };
        #[cfg(target_os = "macos")]
        let tray_installed = tray.is_some();
        #[cfg(not(target_os = "macos"))]
        let tray_installed = false;

        // Without a tray icon hiding the window would leave no way to get
        // it back, so keep the old close-to-quit behavior as a fallback.
        if !tray_installed {
            cx.on_window_closed(|cx, _| cx.quit()).detach();
        }

        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(90.), px(64.)),
                size: size(px(1280.), px(840.)),
            })),
            titlebar: Some(TitlebarOptions {
                title: Some("Meow Desktop".into()),
                ..Default::default()
            }),
            window_min_size: Some(size(px(1080.), px(720.))),
            app_id: Some("io.meow.desktop".to_string()),
            ..Default::default()
        };

        gpui_kit::open_window(options, cx, move |window, cx| {
            #[cfg(target_os = "macos")]
            {
                if tray_installed {
                    // Hiding keeps the window, AppView and DesktopHandle
                    // alive. Only the tray's Quit action (cx.quit) may
                    // tear down the core and restore the system proxy.
                    window.on_window_should_close(cx, |_window, cx| {
                        cx.hide();
                        false
                    });
                }
                cx.new(|cx| AppView::new(core, initial, events, tray, tray_actions, window, cx))
            }
            #[cfg(not(target_os = "macos"))]
            {
                cx.new(|cx| AppView::new(core, initial, events, window, cx))
            }
        })
        .detach_and_log_err(cx);
    });
}

#[cfg(any(unix, windows))]
fn install_signal_watcher(shutdown: meow_desktop_core::ShutdownToken) {
    let spawned = std::thread::Builder::new()
        .name("meow-desktop-signals".to_string())
        .spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            runtime.block_on(async move {
                #[cfg(unix)]
                {
                    use tokio::signal::unix::{SignalKind, signal};
                    let Ok(mut terminate) = signal(SignalKind::terminate()) else {
                        return;
                    };
                    let Ok(mut interrupt) = signal(SignalKind::interrupt()) else {
                        return;
                    };
                    tokio::select! {
                        _ = terminate.recv() => {}
                        _ = interrupt.recv() => {}
                    }
                }
                #[cfg(windows)]
                {
                    // Console Ctrl+C / Ctrl+Break. Closing the window is
                    // handled by GPUI's window-close observer instead.
                    if tokio::signal::ctrl_c().await.is_err() {
                        return;
                    }
                }
                shutdown.shutdown_blocking(std::time::Duration::from_secs(8));
                std::process::exit(0);
            });
        });
    if let Err(error) = spawned {
        eprintln!("meow-desktop: could not install signal watcher: {error}");
    }
}

#[cfg(not(any(unix, windows)))]
fn install_signal_watcher(_shutdown: meow_desktop_core::ShutdownToken) {}
