//! macOS menu bar tray (Phase 1).
//!
//! The tray lives on the GPUI main thread and only routes menu actions back to
//! `AppView`. It must never own or shut down the core directly: closing the
//! main window hides the app, while quitting through the tray goes through
//! GPUI's normal quit path (`on_app_quit`) so system-proxy recovery and kernel
//! cleanup remain intact.

use meow_desktop_core::{AppSnapshot, CorePhase, ProxyPhase};
use std::io::Cursor;
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedSender;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

const TRAY_ICON_PNG: &[u8] = include_bytes!("../../../assets/tray-icon.png");
const TRAY_ICON_PIXELS: u32 = 36;
const TRAY_ICON_POINT_SIZE: u32 = 18;
const TRAY_ICON_SCALE: f64 = TRAY_ICON_PIXELS as f64 / TRAY_ICON_POINT_SIZE as f64;

const SHOW_WINDOW_ID: &str = "io.meow.desktop.tray.show-window";
const CORE_STATUS_ID: &str = "io.meow.desktop.tray.core-status";
const PROXY_STATUS_ID: &str = "io.meow.desktop.tray.proxy-status";
const PROXY_ACTION_ID: &str = "io.meow.desktop.tray.proxy-action";
const QUIT_ID: &str = "io.meow.desktop.tray.quit";

/// Menu actions forwarded from the tray to `AppView` on the GPUI main thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrayAction {
    ShowWindow,
    /// Resolve to Enable/Disable from the latest snapshot when handled, so a
    /// click always matches the state the menu currently reflects.
    ToggleProxy,
    Quit,
}

impl TrayAction {
    fn from_menu_id(id: &str) -> Option<Self> {
        match id {
            SHOW_WINDOW_ID => Some(Self::ShowWindow),
            PROXY_ACTION_ID => Some(Self::ToggleProxy),
            QUIT_ID => Some(Self::Quit),
            _ => None,
        }
    }
}

/// The system-proxy command a tray click (or the main UI button) should issue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProxyAction {
    Enable,
    Disable,
}

/// Pure state mapping shared by the menu labels, the enabled flag and the
/// action handler. Mirrors the header proxy toggle in `AppView`.
pub(crate) fn proxy_action(core: CorePhase, proxy: ProxyPhase) -> Option<ProxyAction> {
    match (core, proxy) {
        (CorePhase::Running, ProxyPhase::Off) => Some(ProxyAction::Enable),
        (CorePhase::Running, ProxyPhase::On | ProxyPhase::Error) => Some(ProxyAction::Disable),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TrayMenuModel {
    core_status: &'static str,
    proxy_status: &'static str,
    proxy_action_label: &'static str,
    proxy_action: Option<ProxyAction>,
}

impl TrayMenuModel {
    fn from_snapshot(snapshot: &AppSnapshot) -> Self {
        Self::from_phases(snapshot.core.phase, snapshot.proxy.phase)
    }

    fn from_phases(core: CorePhase, proxy: ProxyPhase) -> Self {
        let core_status = match core {
            CorePhase::Stopped => "内核：已停止",
            CorePhase::Starting => "内核：正在启动…",
            CorePhase::Running => "内核：运行中",
            CorePhase::Stopping => "内核：正在停止…",
            CorePhase::Faulted => "内核：启动异常",
        };
        let proxy_status = match proxy {
            ProxyPhase::Off => "系统代理：已关闭",
            ProxyPhase::Enabling => "系统代理：正在开启…",
            ProxyPhase::On => "系统代理：已开启",
            ProxyPhase::Disabling => "系统代理：正在关闭…",
            ProxyPhase::Error => "系统代理：需要恢复",
        };
        let proxy_action = proxy_action(core, proxy);
        let proxy_action_label = match (core, proxy) {
            (CorePhase::Running, ProxyPhase::Off) => "开启代理",
            (CorePhase::Running, ProxyPhase::Enabling) => "正在开启…",
            (CorePhase::Running, ProxyPhase::On) => "关闭代理",
            (CorePhase::Running, ProxyPhase::Disabling) => "正在关闭…",
            (CorePhase::Running, ProxyPhase::Error) => "恢复系统代理",
            (CorePhase::Starting, _) => "内核加载中…",
            (CorePhase::Stopping, _) => "内核处理中…",
            (CorePhase::Faulted | CorePhase::Stopped, _) => "内核未就绪",
        };
        Self {
            core_status,
            proxy_status,
            proxy_action_label,
            proxy_action,
        }
    }
}

/// Owns the `NSStatusItem` and mutable menu item handles. Dropping it removes
/// the icon from the menu bar, so `AppView` keeps it alive for the app lifetime.
pub(crate) struct TrayController {
    _tray: TrayIcon,
    _menu: Menu,
    core_status_item: MenuItem,
    proxy_status_item: MenuItem,
    proxy_action_item: MenuItem,
    model: TrayMenuModel,
}

impl TrayController {
    /// Builds the tray on the main thread. Must be called inside GPUI's
    /// `Application::run` callback after macOS has finished launching.
    pub(crate) fn install(
        initial: &AppSnapshot,
        actions: UnboundedSender<TrayAction>,
    ) -> Result<Self, String> {
        let icon = load_template_icon()?;
        let model = TrayMenuModel::from_snapshot(initial);

        let show_window_item = MenuItem::with_id(SHOW_WINDOW_ID, "显示主窗口", true, None);
        let separator_one = PredefinedMenuItem::separator();
        let core_status_item = MenuItem::with_id(CORE_STATUS_ID, model.core_status, false, None);
        let proxy_status_item = MenuItem::with_id(PROXY_STATUS_ID, model.proxy_status, false, None);
        let proxy_action_item = MenuItem::with_id(
            PROXY_ACTION_ID,
            model.proxy_action_label,
            model.proxy_action.is_some(),
            None,
        );
        let separator_two = PredefinedMenuItem::separator();
        let quit_item = MenuItem::with_id(QUIT_ID, "退出 Meow Desktop", true, None);

        let menu = Menu::with_items(&[
            &show_window_item as &dyn tray_icon::menu::IsMenuItem,
            &separator_one,
            &core_status_item,
            &proxy_status_item,
            &proxy_action_item,
            &separator_two,
            &quit_item,
        ])
        .map_err(|error| format!("无法构建菜单栏菜单：{error}"))?;

        let tray = TrayIconBuilder::new()
            .with_tooltip("Meow Desktop")
            .with_icon_templated(icon)
            .with_autosave_name("io.meow.desktop.tray")
            .with_menu(Box::new(menu.clone()))
            .build()
            .map_err(|error| format!("无法创建菜单栏托盘图标：{error}"))?;

        // `muda` only keeps one process-wide handler. Send events into a Tokio
        // channel; the GPUI foreground task wakes through its dispatcher and
        // handles the action on the main thread after the native menu closes.
        MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
            if let Some(action) = TrayAction::from_menu_id(&event.id.0) {
                let _ = actions.send(action);
            }
        })));

        Ok(Self {
            _tray: tray,
            _menu: menu,
            core_status_item,
            proxy_status_item,
            proxy_action_item,
            model,
        })
    }

    /// Updates labels and enabled state from a structural core snapshot.
    /// Called on the GPUI main thread whenever `CoreEvent::Snapshot` arrives.
    pub(crate) fn sync(&mut self, snapshot: &AppSnapshot) {
        let model = TrayMenuModel::from_snapshot(snapshot);
        if model == self.model {
            return;
        }
        self.core_status_item.set_text(model.core_status);
        self.proxy_status_item.set_text(model.proxy_status);
        self.proxy_action_item.set_text(model.proxy_action_label);
        self.proxy_action_item
            .set_enabled(model.proxy_action.is_some());
        self.model = model;
    }
}

impl Drop for TrayController {
    fn drop(&mut self) {
        MenuEvent::set_event_handler(None);
    }
}

/// Ask macOS to unhide the application. `app::show_main_window` then activates
/// the existing window without creating a second `AppView`/`DesktopHandle`.
pub(crate) fn unhide_application() {
    let Some(mtm) = objc2::MainThreadMarker::new() else {
        return;
    };
    let application = objc2_app_kit::NSApplication::sharedApplication(mtm);
    application.unhide(None);
}

fn load_template_icon() -> Result<Icon, String> {
    let (rgba, width, height) = decode_tray_icon_png(TRAY_ICON_PNG)?;
    if width != TRAY_ICON_PIXELS || height != TRAY_ICON_PIXELS {
        return Err(format!(
            "托盘图标尺寸必须为 {TRAY_ICON_PIXELS}x{TRAY_ICON_PIXELS}，实际为 {width}x{height}"
        ));
    }
    Icon::from_rgba_with_scale(rgba, width, height, TRAY_ICON_SCALE)
        .map_err(|error| format!("无法创建托盘模板图标：{error}"))
}

fn decode_tray_icon_png(bytes: &[u8]) -> Result<(Vec<u8>, u32, u32), String> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA);
    let mut reader = decoder
        .read_info()
        .map_err(|error| format!("无法读取托盘图标 PNG：{error}"))?;
    let mut buffer = vec![
        0u8;
        reader
            .output_buffer_size()
            .ok_or_else(|| "托盘图标过大，无法解码".to_string())?
    ];
    let info = reader
        .next_frame(&mut buffer)
        .map_err(|error| format!("无法解码托盘图标 PNG：{error}"))?;
    if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
        return Err("托盘图标必须是 8-bit RGBA PNG".to_string());
    }
    buffer.truncate(info.buffer_size());
    Ok((buffer, info.width, info.height))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tray_icon::menu::MenuId;

    #[test]
    fn proxy_action_matches_the_ui_toggle_semantics() {
        assert_eq!(
            proxy_action(CorePhase::Running, ProxyPhase::Off),
            Some(ProxyAction::Enable)
        );
        assert_eq!(
            proxy_action(CorePhase::Running, ProxyPhase::On),
            Some(ProxyAction::Disable)
        );
        assert_eq!(
            proxy_action(CorePhase::Running, ProxyPhase::Error),
            Some(ProxyAction::Disable)
        );
        for proxy in [ProxyPhase::Enabling, ProxyPhase::Disabling] {
            assert_eq!(proxy_action(CorePhase::Running, proxy), None);
        }
        for core in [
            CorePhase::Stopped,
            CorePhase::Starting,
            CorePhase::Stopping,
            CorePhase::Faulted,
        ] {
            for proxy in [
                ProxyPhase::Off,
                ProxyPhase::Enabling,
                ProxyPhase::On,
                ProxyPhase::Disabling,
                ProxyPhase::Error,
            ] {
                assert_eq!(proxy_action(core, proxy), None);
            }
        }
    }

    #[test]
    fn menu_labels_and_enabled_state_follow_phases() {
        let cases = [
            (
                CorePhase::Running,
                ProxyPhase::Off,
                "开启代理",
                true,
                "内核：运行中",
                "系统代理：已关闭",
            ),
            (
                CorePhase::Running,
                ProxyPhase::Enabling,
                "正在开启…",
                false,
                "内核：运行中",
                "系统代理：正在开启…",
            ),
            (
                CorePhase::Running,
                ProxyPhase::On,
                "关闭代理",
                true,
                "内核：运行中",
                "系统代理：已开启",
            ),
            (
                CorePhase::Running,
                ProxyPhase::Disabling,
                "正在关闭…",
                false,
                "内核：运行中",
                "系统代理：正在关闭…",
            ),
            (
                CorePhase::Running,
                ProxyPhase::Error,
                "恢复系统代理",
                true,
                "内核：运行中",
                "系统代理：需要恢复",
            ),
            (
                CorePhase::Starting,
                ProxyPhase::Off,
                "内核加载中…",
                false,
                "内核：正在启动…",
                "系统代理：已关闭",
            ),
            (
                CorePhase::Stopping,
                ProxyPhase::Off,
                "内核处理中…",
                false,
                "内核：正在停止…",
                "系统代理：已关闭",
            ),
            (
                CorePhase::Faulted,
                ProxyPhase::Off,
                "内核未就绪",
                false,
                "内核：启动异常",
                "系统代理：已关闭",
            ),
            (
                CorePhase::Stopped,
                ProxyPhase::Off,
                "内核未就绪",
                false,
                "内核：已停止",
                "系统代理：已关闭",
            ),
        ];
        for (core, proxy, action_label, enabled, core_status, proxy_status) in cases {
            let model = TrayMenuModel::from_phases(core, proxy);
            assert_eq!(model.proxy_action_label, action_label, "{core:?}/{proxy:?}");
            assert_eq!(model.proxy_action.is_some(), enabled, "{core:?}/{proxy:?}");
            assert_eq!(model.core_status, core_status, "{core:?}/{proxy:?}");
            assert_eq!(model.proxy_status, proxy_status, "{core:?}/{proxy:?}");
        }

        let mut snapshot = AppSnapshot::default();
        snapshot.core.phase = CorePhase::Running;
        snapshot.proxy.phase = ProxyPhase::On;
        let model = TrayMenuModel::from_snapshot(&snapshot);
        assert_eq!(model.proxy_action, Some(ProxyAction::Disable));
    }

    #[test]
    fn only_actionable_menu_ids_are_routed() {
        assert_eq!(
            TrayAction::from_menu_id(SHOW_WINDOW_ID),
            Some(TrayAction::ShowWindow)
        );
        assert_eq!(
            TrayAction::from_menu_id(PROXY_ACTION_ID),
            Some(TrayAction::ToggleProxy)
        );
        assert_eq!(TrayAction::from_menu_id(QUIT_ID), Some(TrayAction::Quit));
        assert_eq!(TrayAction::from_menu_id(CORE_STATUS_ID), None);
        assert_eq!(TrayAction::from_menu_id(PROXY_STATUS_ID), None);
        assert_eq!(TrayAction::from_menu_id("some.other.menu"), None);
        // MenuId is the type carried by real `muda::MenuEvent`s.
        assert_eq!(
            TrayAction::from_menu_id(&MenuId::new(QUIT_ID).0),
            Some(TrayAction::Quit)
        );
    }

    #[test]
    fn tray_icon_is_a_36px_monochrome_template_bitmap() {
        let (rgba, width, height) =
            decode_tray_icon_png(TRAY_ICON_PNG).expect("embedded tray icon decodes");
        assert_eq!((width, height), (36, 36));
        assert_eq!(rgba.len(), 36 * 36 * 4);

        let alpha = |x: usize, y: usize| rgba[(y * 36 + x) * 4 + 3];
        assert_eq!(alpha(0, 0), 0, "canvas corners stay transparent");
        assert_eq!(alpha(35, 35), 0, "canvas corners stay transparent");
        assert!(
            alpha(18, 16) > 200,
            "cat head is solid in the alpha channel"
        );
        assert!(alpha(12, 20) < 40, "left eye is an alpha cut-out");
        assert!(alpha(24, 20) < 40, "right eye is an alpha cut-out");
        let visible = rgba
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|pixel| pixel[3] > 0)
            .count();
        assert!(
            (300..1200).contains(&visible),
            "template should have a clear silhouette, got {visible} lit pixels"
        );
        assert!(
            load_template_icon().is_ok(),
            "the PNG converts into a tray_icon::Icon"
        );
    }
}
