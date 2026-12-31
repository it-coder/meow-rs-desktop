//! Root GPUI view for Meow Desktop. All kernel/process work stays in
//! `meow-desktop-core`; this layer only renders snapshots and sends commands.

use crate::format as fmt;
use crate::import::read_yaml_file;
use crate::theme;
#[cfg(target_os = "macos")]
use crate::tray::{ProxyAction, TrayAction, TrayController, proxy_action};
use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::*;
use meow_desktop_core::{
    AppSnapshot, Command, ConnectionView, CoreEvent, CorePhase, DesktopHandle, LogEntry, Notice,
    NoticeLevel, ProfileSummary, ProxyGroup, ProxyNode, ProxyPhase, RuleView, TrafficState,
    sample_profile_yaml,
};
use std::collections::VecDeque;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedReceiver;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Overview,
    Proxies,
    Connections,
    Rules,
    Logs,
    Profiles,
}

impl Page {
    const ALL: [Page; 6] = [
        Page::Overview,
        Page::Proxies,
        Page::Connections,
        Page::Rules,
        Page::Logs,
        Page::Profiles,
    ];

    fn label(self) -> &'static str {
        match self {
            Page::Overview => "概览",
            Page::Proxies => "代理",
            Page::Connections => "连接",
            Page::Rules => "规则",
            Page::Logs => "日志",
            Page::Profiles => "配置档案",
        }
    }

    fn glyph(self) -> &'static str {
        match self {
            Page::Overview => "◈",
            Page::Proxies => "⇄",
            Page::Connections => "⌁",
            Page::Rules => "☰",
            Page::Logs => "▤",
            Page::Profiles => "▣",
        }
    }

    fn subtitle(self) -> &'static str {
        match self {
            Page::Overview => "看一眼就知道代理是否安好，以及流量正往哪里去。",
            Page::Proxies => "选择出口节点，或让内核按策略自动决定。",
            Page::Connections => "当前经过本机代理的实时连接。",
            Page::Rules => "分流规则的只读视图，随时搜索命中路径。",
            Page::Logs => "内核运行日志。日志可能包含访问目标，请勿随意分享。",
            Page::Profiles => "以标准 Clash / meow YAML 管理配置，不锁定格式。",
        }
    }
}

pub struct AppView {
    core: DesktopHandle,
    snapshot: AppSnapshot,
    logs: VecDeque<LogEntry>,
    traffic_history: VecDeque<TrafficState>,
    notices: Vec<Notice>,
    page: Page,
    selected_group: Option<String>,
    rule_search: Entity<InputState>,
    log_search: Entity<InputState>,
    profile_name: Entity<InputState>,
    profile_yaml: Entity<TextareaState>,
    log_level_filter: u8,
    log_paused: bool,
    connection_filter: u8,
    #[cfg(target_os = "macos")]
    tray: Option<TrayController>,
    _subscriptions: Vec<Subscription>,
    _quit: Subscription,
}

impl AppView {
    pub fn new(
        core: DesktopHandle,
        snapshot: AppSnapshot,
        mut events: UnboundedReceiver<CoreEvent>,
        #[cfg(target_os = "macos")] mut tray: Option<TrayController>,
        #[cfg(target_os = "macos")] mut tray_actions: UnboundedReceiver<TrayAction>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let rule_search =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜索规则类型、内容或策略…"));
        let log_search = cx.new(|cx| InputState::new(window, cx).placeholder("搜索日志内容…"));
        let profile_name =
            cx.new(|cx| InputState::new(window, cx).placeholder("例如：公司节点 / 家庭路由"));
        let profile_yaml = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(12)
                .default_value(sample_profile_yaml())
                .placeholder("在这里粘贴 Clash / meow YAML 配置…")
        });

        let subscriptions = vec![
            cx.subscribe_in(
                &rule_search,
                window,
                |_this, _state, _event: &InputEvent, _window, cx| cx.notify(),
            ),
            cx.subscribe_in(
                &log_search,
                window,
                |_this, _state, _event: &InputEvent, _window, cx| cx.notify(),
            ),
        ];

        let mut notices = Vec::new();
        if snapshot.core.phase == CorePhase::Faulted
            && let Some(message) = snapshot.core.message.clone()
        {
            notices.push(Notice {
                id: 0,
                level: NoticeLevel::Error,
                title: "内核初始化失败".to_string(),
                message,
            });
        }

        let selected_group = default_group_name(&snapshot);
        let quit = cx.on_app_quit(|this, _cx| {
            this.core.shutdown_blocking(Duration::from_secs(8));
            async {}
        });

        cx.spawn(async move |this, cx| {
            while let Some(event) = events.recv().await {
                if this
                    .update(cx, |this, cx| {
                        this.apply_event(event, cx);
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        #[cfg(target_os = "macos")]
        {
            if let Some(tray) = tray.as_mut() {
                tray.sync(&snapshot);
            }
            cx.spawn(async move |this, cx| {
                while let Some(action) = tray_actions.recv().await {
                    if this
                        .update(cx, |this, cx| {
                            this.apply_tray_action(action, cx);
                            cx.notify();
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
        }

        Self {
            core,
            snapshot,
            logs: VecDeque::new(),
            traffic_history: VecDeque::new(),
            notices,
            page: Page::Overview,
            selected_group,
            rule_search,
            log_search,
            profile_name,
            profile_yaml,
            log_level_filter: 0,
            log_paused: false,
            connection_filter: 0,
            #[cfg(target_os = "macos")]
            tray,
            _subscriptions: subscriptions,
            _quit: quit,
        }
    }

    fn apply_event(&mut self, event: CoreEvent, cx: &mut Context<Self>) {
        match event {
            CoreEvent::Snapshot(snapshot) => {
                if snapshot.core.phase != CorePhase::Running {
                    self.traffic_history.clear();
                }
                self.snapshot = (*snapshot).clone();
                self.normalize_selected_group();
                #[cfg(target_os = "macos")]
                self.sync_tray();
            }
            CoreEvent::Traffic(traffic) => {
                self.snapshot.traffic = traffic.clone();
                self.traffic_history.push_back(traffic);
                while self.traffic_history.len() > 44 {
                    self.traffic_history.pop_front();
                }
            }
            CoreEvent::Connections(batch) => {
                self.snapshot.connections = batch.connections;
                self.snapshot.memory_bytes = batch.memory_bytes;
            }
            CoreEvent::Log(entry) => {
                if !self.log_paused {
                    self.logs.push_back(entry);
                    while self.logs.len() > 1200 {
                        self.logs.pop_front();
                    }
                }
            }
            CoreEvent::Notice(notice) => {
                let notice_id = notice.id;
                let dismiss_after = match notice.level {
                    NoticeLevel::Info | NoticeLevel::Success => Some(Duration::from_secs(4)),
                    NoticeLevel::Warning => Some(Duration::from_secs(8)),
                    NoticeLevel::Error => None,
                };
                let duplicate = self.notices.last().is_some_and(|last| {
                    last.title == notice.title && last.message == notice.message
                });
                if !duplicate {
                    self.notices.push(notice);
                    while self.notices.len() > 3 {
                        self.notices.remove(0);
                    }
                    if let Some(delay) = dismiss_after {
                        Self::schedule_notice_dismiss(notice_id, delay, cx);
                    }
                }
            }
        }
    }

    #[cfg(target_os = "macos")]
    fn sync_tray(&mut self) {
        if let Some(tray) = self.tray.as_mut() {
            tray.sync(&self.snapshot);
        }
    }

    #[cfg(target_os = "macos")]
    fn apply_tray_action(&mut self, action: TrayAction, cx: &mut Context<Self>) {
        match action {
            TrayAction::ShowWindow => show_main_window(cx),
            TrayAction::ToggleProxy => {
                match proxy_action(self.snapshot.core.phase, self.snapshot.proxy.phase) {
                    Some(ProxyAction::Enable) => self.core.send(Command::EnableProxy),
                    Some(ProxyAction::Disable) => self.core.send(Command::DisableProxy),
                    None => {}
                }
            }
            TrayAction::Quit => cx.quit(),
        }
    }

    fn schedule_notice_dismiss(id: u64, delay: Duration, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |this, cx| {
                let before = this.notices.len();
                this.notices.retain(|notice| notice.id != id);
                if this.notices.len() != before {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn push_local_notice(
        &mut self,
        level: NoticeLevel,
        title: impl Into<String>,
        message: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        let id = 9_000_000 + self.notices.len() as u64;
        self.notices.push(Notice {
            id,
            level,
            title: title.into(),
            message: message.into(),
        });
        while self.notices.len() > 3 {
            self.notices.remove(0);
        }
        if !matches!(level, NoticeLevel::Error) {
            Self::schedule_notice_dismiss(id, Duration::from_secs(5), cx);
        }
    }

    fn pick_yaml_file(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择 Clash / meow YAML 配置".into()),
        });
        cx.spawn(async move |this, cx| {
            let picked = receiver.await;
            let result = match picked {
                Ok(Ok(Some(paths))) => match paths.into_iter().next() {
                    Some(path) => read_yaml_file(&path),
                    None => return,
                },
                Ok(Ok(None)) => return,
                Ok(Err(error)) => Err(format!("无法打开文件选择器：{error}")),
                Err(_) => return,
            };
            match result {
                Ok((name, yaml)) => {
                    let _ = this.update(cx, |this, cx| {
                        this.core.send(Command::ImportProfile { name, yaml });
                        cx.notify();
                    });
                }
                Err(error) => {
                    let _ = this.update(cx, |this, cx| {
                        this.push_local_notice(NoticeLevel::Error, "导入文件失败", error, cx);
                    });
                }
            }
        })
        .detach();
    }

    fn normalize_selected_group(&mut self) {
        let valid = self
            .selected_group
            .as_deref()
            .is_some_and(|name| self.snapshot.groups.iter().any(|group| group.name == name));
        if !valid {
            self.selected_group = default_group_name(&self.snapshot);
        }
    }

    fn selected_group_name(&self) -> Option<String> {
        if let Some(selected) = &self.selected_group
            && self
                .snapshot
                .groups
                .iter()
                .any(|group| &group.name == selected)
        {
            return Some(selected.clone());
        }
        default_group_name(&self.snapshot)
    }

    fn current_group(&self) -> Option<&ProxyGroup> {
        let name = self.selected_group_name()?;
        self.snapshot.groups.iter().find(|group| group.name == name)
    }

    fn render_notices(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        self.notices
            .iter()
            .map(|notice| {
                let id = notice.id;
                let (bg, border, glyph, fg) = match notice.level {
                    NoticeLevel::Info => (theme::INFO_SOFT, 0xCBD9F2, "i", theme::INFO),
                    NoticeLevel::Success => (theme::SUCCESS_SOFT, 0xBFE2D2, "✓", theme::SUCCESS),
                    NoticeLevel::Warning => (theme::WARNING_SOFT, 0xECD9AE, "!", theme::WARNING),
                    NoticeLevel::Error => (theme::DANGER_SOFT, 0xECC1BC, "×", theme::DANGER),
                };
                h_flex()
                    .w_full()
                    .items_start()
                    .gap_3()
                    .px_4()
                    .py_3()
                    .rounded(px(12.))
                    .bg(rgb(bg))
                    .border_1()
                    .border_color(rgb(border))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(fg))
                            .child(glyph),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(fg))
                                    .child(notice.title.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme::TEXT))
                                    .child(notice.message.clone()),
                            ),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("notice-close-{id}")))
                            .role(Role::Button)
                            .aria_label("关闭通知")
                            .cursor_pointer()
                            .px_2()
                            .py_1()
                            .rounded(px(7.))
                            .text_size(px(11.))
                            .text_color(rgb(theme::MUTED))
                            .hover(|style| style.bg(rgb(theme::SURFACE)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.notices.retain(|notice| notice.id != id);
                                cx.notify();
                            }))
                            .test_support()
                            .child("关闭"),
                    )
                    .into_any_element()
            })
            .collect()
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut nav = Vec::new();
        for page in Page::ALL {
            let active = self.page == page;
            let mut item = h_flex()
                .id(SharedString::from(format!("nav-{}", page.label())))
                .role(Role::Button)
                .aria_label(page.label())
                .w_full()
                .h(px(42.))
                .px(px(12.))
                .gap_3()
                .rounded(px(11.))
                .cursor_pointer()
                .items_center()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.page = page;
                    cx.notify();
                }));
            if active {
                item = item.bg(rgb(theme::ACCENT)).text_color(rgb(theme::INK));
            } else {
                item = item
                    .text_color(rgb(0xC9C4BB))
                    .hover(|style| style.bg(rgb(theme::INK_SOFT)).text_color(rgb(theme::CREAM)));
            }
            nav.push(
                item.child(
                    div()
                        .w(px(18.))
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(page.glyph()),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(if active {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .child(page.label()),
                )
                .test_support()
                .into_any_element(),
            );
        }

        let phase = self.snapshot.core.phase;
        let proxy_phase = self.snapshot.proxy.phase;
        let (proxy_state_label, proxy_state_color) = match proxy_phase {
            ProxyPhase::On => ("已开启", theme::SUCCESS),
            ProxyPhase::Enabling | ProxyPhase::Disabling => ("处理中", theme::WARNING),
            ProxyPhase::Error => ("需要恢复", theme::DANGER),
            ProxyPhase::Off => ("已关闭", theme::MUTED_LIGHT),
        };
        let active_name = self
            .snapshot
            .active_profile()
            .map(|profile| profile.name.clone())
            .unwrap_or_else(|| "未选择配置".to_string());
        let profile_count = self.snapshot.profiles.len();

        v_flex()
            .w(px(232.))
            .h_full()
            .flex_shrink_0()
            .bg(rgb(theme::INK))
            .px(px(16.))
            .pt(px(22.))
            .pb(px(16.))
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .px(px(4.))
                    .child(
                        div()
                            .w(px(36.))
                            .h(px(36.))
                            .rounded(px(12.))
                            .bg(rgb(theme::ACCENT))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(19.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(theme::INK))
                            .child("m"),
                    )
                    .child(
                        v_flex()
                            .gap_0()
                            .child(
                                div()
                                    .text_size(px(20.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(theme::CREAM))
                                    .child("meow"),
                            )
                            .child(
                                div()
                                    .text_size(px(9.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::MUTED_LIGHT))
                                    .child("DESKTOP  ·  LOCAL PROXY"),
                            ),
                    ),
            )
            .child(
                div()
                    .mt(px(26.))
                    .mb(px(8.))
                    .px(px(10.))
                    .text_size(px(10.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(0x9F9A91))
                    .child("工作台"),
            )
            .child(v_flex().w_full().gap_1().children(nav))
            .child(div().flex_1())
            .child(
                v_flex()
                    .w_full()
                    .gap_2()
                    .p(px(14.))
                    .rounded(px(16.))
                    .bg(rgb(theme::INK_SOFT))
                    .border_1()
                    .border_color(rgb(0x383D46))
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .w(px(8.))
                                    .h(px(8.))
                                    .rounded_full()
                                    .bg(rgb(fmt::phase_color(phase))),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::CREAM))
                                    .child(format!("内核 · {}", fmt::phase_label(phase))),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(0xC7C2B9))
                            .child(format!("当前配置：{}", fmt::one_line(&active_name, 16))),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .w(px(7.))
                                    .h(px(7.))
                                    .rounded_full()
                                    .bg(rgb(proxy_state_color)),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(0xD8D3CA))
                                    .child(format!("系统代理 · {proxy_state_label}")),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(10.))
                            .text_color(rgb(0x9F9A91))
                            .child(format!("{profile_count} 份档案 · 仅回环控制")),
                    ),
            )
            .into_any_element()
    }

    fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let phase = self.snapshot.core.phase;
        let proxy_phase = self.snapshot.proxy.phase;
        let (proxy_label, proxy_action): (&str, Option<bool>) = match (phase, proxy_phase) {
            (CorePhase::Running, ProxyPhase::Off) => ("开启代理", Some(true)),
            (CorePhase::Running, ProxyPhase::Enabling) => ("正在开启…", None),
            (CorePhase::Running, ProxyPhase::On) => ("关闭代理", Some(false)),
            (CorePhase::Running, ProxyPhase::Disabling) => ("正在关闭…", None),
            (CorePhase::Running, ProxyPhase::Error) => ("恢复系统代理", Some(false)),
            (CorePhase::Starting, _) => ("内核加载中…", None),
            (CorePhase::Stopping, _) => ("内核处理中…", None),
            (CorePhase::Faulted | CorePhase::Stopped, _) => ("内核未就绪", None),
        };
        let reload_needed = matches!(phase, CorePhase::Faulted | CorePhase::Stopped);
        let status_bg = match phase {
            CorePhase::Running => theme::SUCCESS_SOFT,
            CorePhase::Faulted => theme::DANGER_SOFT,
            CorePhase::Starting | CorePhase::Stopping => theme::WARNING_SOFT,
            CorePhase::Stopped => theme::SOFT,
        };
        v_flex()
            .w_full()
            .px(px(28.))
            .pt(px(22.))
            .pb(px(14.))
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .gap_4()
                    .child(
                        v_flex()
                            .gap_1()
                            .min_w(px(0.))
                            .child(
                                div()
                                    .text_size(px(25.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(theme::TEXT))
                                    .child(self.page.label()),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme::MUTED))
                                    .child(self.page.subtitle()),
                            ),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .flex_shrink_0()
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_2()
                                    .px(px(11.))
                                    .py(px(6.))
                                    .rounded_full()
                                    .bg(rgb(status_bg))
                                    .child(
                                        div()
                                            .w(px(7.))
                                            .h(px(7.))
                                            .rounded_full()
                                            .bg(rgb(fmt::phase_color(phase))),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(theme::TEXT))
                                            .child(fmt::phase_label(phase)),
                                    ),
                            )
                            .child(
                                Button::new("global-proxy-toggle")
                                    .primary()
                                    .small()
                                    .label(proxy_label)
                                    .on_click(cx.listener(move |this, _, _, _| {
                                        if let Some(enable) = proxy_action {
                                            this.core.send(if enable {
                                                Command::EnableProxy
                                            } else {
                                                Command::DisableProxy
                                            });
                                        }
                                    })),
                            )
                            .children(reload_needed.then(|| {
                                Button::new("reload-kernel")
                                    .small()
                                    .label("重载内核")
                                    .on_click(cx.listener(|this, _, _, _| {
                                        this.core.send(Command::RestartCore);
                                    }))
                            }))
                            .child(
                                Button::new("header-refresh")
                                    .ghost()
                                    .small()
                                    .label("刷新")
                                    .on_click(cx.listener(|this, _, _, _| {
                                        this.core.send(Command::Refresh);
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_overview(&self, cx: &mut Context<Self>) -> AnyElement {
        let phase = self.snapshot.core.phase;
        let running = phase == CorePhase::Running;
        let proxy_phase = self.snapshot.proxy.phase;
        let profile_name = self
            .snapshot
            .active_profile()
            .map(|profile| profile.name.clone())
            .unwrap_or_else(|| "未选择配置".to_string());
        let config = self.snapshot.config.clone();
        let endpoints = config
            .as_ref()
            .map(fmt::proxy_endpoints)
            .unwrap_or_default();
        let mode = config
            .as_ref()
            .map(|config| config.mode.clone())
            .unwrap_or_else(|| "rule".to_string());
        let allow_lan = config.as_ref().is_some_and(|config| config.allow_lan);

        let (hero_title, hero_sub, hero_action_label, hero_action): (
            &str,
            &str,
            &str,
            Option<bool>,
        ) = match (phase, proxy_phase) {
            (CorePhase::Running, ProxyPhase::Off) => (
                "内核已就绪",
                "代理当前未开启：系统流量不会被接管。代理组、节点与规则可正常浏览和切换，开启代理后立即生效。",
                "开启代理",
                Some(true),
            ),
            (CorePhase::Running, ProxyPhase::Enabling) => (
                "正在开启代理",
                "正在把系统代理指向本地监听端口，请稍候…",
                "正在开启…",
                None,
            ),
            (CorePhase::Running, ProxyPhase::On) => (
                "代理已生效",
                "系统代理已指向本机内核。关闭代理会恢复开启前的系统代理设置，内核继续运行。",
                "关闭代理",
                Some(false),
            ),
            (CorePhase::Running, ProxyPhase::Disabling) => (
                "正在关闭代理",
                "正在恢复开启前的系统代理设置；内核保持运行。",
                "正在关闭…",
                None,
            ),
            (CorePhase::Running, ProxyPhase::Error) => (
                "代理开关需要恢复",
                "上一次系统代理操作没有完成。请先点击“恢复系统代理”，成功后再重新开启。",
                "恢复系统代理",
                Some(false),
            ),
            (CorePhase::Starting, _) => (
                "内核正在加载",
                "正在自动载入配置与代理组；完成后即可浏览节点，并由主开关控制系统代理是否生效。",
                "内核加载中…",
                None,
            ),
            (CorePhase::Stopping, _) => (
                "内核正在重新加载",
                "等待旧内核安全收尾，随后会自动载入当前配置。",
                "处理中…",
                None,
            ),
            (CorePhase::Faulted, _) => (
                "内核需要关注",
                "内核没有成功加载；请查看下方原因，修复后点击“重载内核”。",
                "内核未就绪",
                None,
            ),
            (CorePhase::Stopped, _) => (
                "内核尚未运行",
                "常驻内核当前未运行，请点击右上角“重载内核”恢复。",
                "内核未就绪",
                None,
            ),
        };

        let mut hero_chips = Vec::new();
        let (proxy_chip_text, proxy_chip_fg, proxy_chip_bg) = match proxy_phase {
            ProxyPhase::On => ("系统代理  ·  已开启", theme::SUCCESS, theme::SUCCESS_SOFT),
            ProxyPhase::Enabling | ProxyPhase::Disabling => {
                ("系统代理  ·  处理中", theme::WARNING, theme::WARNING_SOFT)
            }
            ProxyPhase::Error => ("系统代理  ·  需要恢复", theme::DANGER, theme::DANGER_SOFT),
            ProxyPhase::Off => ("系统代理  ·  已关闭", theme::CREAM, theme::INK_SOFT),
        };
        hero_chips.push(hero_chip(
            proxy_chip_text.to_string(),
            proxy_chip_fg,
            proxy_chip_bg,
        ));
        if endpoints.is_empty() {
            hero_chips.push(hero_chip(
                "本地端口  ·  内核就绪后显示".to_string(),
                theme::CREAM,
                theme::INK_SOFT,
            ));
        } else {
            for (index, (label, port)) in endpoints.iter().enumerate() {
                hero_chips.push(hero_chip(
                    format!("{label}  ·  127.0.0.1:{port}"),
                    if index == 0 { theme::INK } else { theme::CREAM },
                    if index == 0 {
                        theme::ACCENT
                    } else {
                        theme::INK_SOFT
                    },
                ));
            }
        }
        hero_chips.push(hero_chip(
            format!("模式  ·  {}", meow_desktop_core::mode_label(&mode)),
            theme::CREAM,
            theme::INK_SOFT,
        ));
        hero_chips.push(hero_chip(
            format!("配置  ·  {}", fmt::one_line(&profile_name, 16)),
            theme::CREAM,
            theme::INK_SOFT,
        ));
        if running {
            hero_chips.push(hero_chip(
                if allow_lan {
                    "本地端口 · 局域网可见，请确认可信".to_string()
                } else {
                    "本地端口 · 仅本机可连接".to_string()
                },
                if allow_lan {
                    theme::DANGER
                } else {
                    theme::SUCCESS
                },
                if allow_lan {
                    theme::DANGER_SOFT
                } else {
                    theme::SUCCESS_SOFT
                },
            ));
        }

        let hero = v_flex()
            .w_full()
            .p(px(26.))
            .rounded(px(22.))
            .bg(rgb(theme::INK))
            .gap_5()
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_start()
                    .gap_4()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::ACCENT))
                                    .child("LOCAL PROXY  ·  MEOW ENGINE"),
                            )
                            .child(
                                div()
                                    .text_size(px(30.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(theme::CREAM))
                                    .child(hero_title),
                            )
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(rgb(0xC5C0B7))
                                    .child(hero_sub),
                            ),
                    )
                    .child(
                        Button::new("proxy-toggle")
                            .primary()
                            .label(hero_action_label)
                            .on_click(cx.listener(move |this, _, _, _| {
                                if let Some(enable) = hero_action {
                                    this.core.send(if enable {
                                        Command::EnableProxy
                                    } else {
                                        Command::DisableProxy
                                    });
                                }
                            })),
                    ),
            )
            .child(h_flex().gap_2().items_center().children(hero_chips));

        let traffic = &self.snapshot.traffic;
        let stats = h_flex()
            .w_full()
            .gap_4()
            .items_start()
            .child(stat_card(
                "下载速度",
                fmt::speed(traffic.down),
                format!("累计 {}", fmt::bytes(traffic.down_total)),
            ))
            .child(stat_card(
                "上传速度",
                fmt::speed(traffic.up),
                format!("累计 {}", fmt::bytes(traffic.up_total)),
            ))
            .child(stat_card(
                "活动连接",
                self.snapshot.connections.len().to_string(),
                "实时连接表".to_string(),
            ))
            .child(stat_card(
                "内核内存",
                if running {
                    fmt::bytes(self.snapshot.memory_bytes)
                } else {
                    "—".to_string()
                },
                "由内核上报的 RSS".to_string(),
            ));

        let mut body = v_flex()
            .id("overview-scroll")
            .size_full()
            .overflow_y_scroll()
            .gap_4()
            .pb(px(8.))
            .child(hero)
            .child(stats);

        if phase == CorePhase::Faulted
            && let Some(message) = &self.snapshot.core.message
        {
            body = body.child(
                v_flex()
                    .w_full()
                    .p(px(18.))
                    .gap_2()
                    .rounded(px(16.))
                    .bg(rgb(theme::DANGER_SOFT))
                    .border_1()
                    .border_color(rgb(0xEBC1BC))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme::DANGER))
                            .child("内核没有正常运行"),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(theme::TEXT))
                            .child(message.clone()),
                    ),
            );
        }

        if proxy_phase == ProxyPhase::Error
            && let Some(message) = &self.snapshot.proxy.message
        {
            body = body.child(
                v_flex()
                    .w_full()
                    .p(px(18.))
                    .gap_2()
                    .rounded(px(16.))
                    .bg(rgb(theme::DANGER_SOFT))
                    .border_1()
                    .border_color(rgb(0xEBC1BC))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme::DANGER))
                            .child("系统代理没有生效 / 需要恢复"),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(theme::TEXT))
                            .child(message.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(theme::MUTED))
                            .child("点击顶部的“恢复系统代理”重试；若仍失败，请按提示检查管理员授权或到“系统设置 → 网络 → 代理”手动恢复。"),
                    ),
            );
        }

        if proxy_phase == ProxyPhase::On && !self.snapshot.proxy.warnings.is_empty() {
            body = body.child(
                v_flex()
                    .w_full()
                    .p(px(18.))
                    .gap_2()
                    .rounded(px(16.))
                    .bg(rgb(theme::WARNING_SOFT))
                    .border_1()
                    .border_color(rgb(0xECD9AE))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme::WARNING))
                            .child("系统代理提示"),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(theme::TEXT))
                            .child(self.snapshot.proxy.warnings.join("\n")),
                    ),
            );
        }

        if !self.snapshot.startup_warnings.is_empty() {
            body = body.child(
                v_flex()
                    .w_full()
                    .p(px(18.))
                    .gap_2()
                    .rounded(px(16.))
                    .bg(rgb(theme::WARNING_SOFT))
                    .border_1()
                    .border_color(rgb(0xECD9AE))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme::WARNING))
                            .child("部分代理端口未能监听"),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(theme::TEXT))
                            .child(self.snapshot.startup_warnings.join("\n")),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(theme::MUTED))
                            .child("请更换配置中的端口，或关闭占用该端口的程序后重新启动代理。其他成功监听的端口仍可使用。"),
                    ),
            );
        }

        body.child(
            h_flex()
                .w_full()
                .gap_4()
                .items_start()
                .child(self.render_traffic_card())
                .child(self.render_mode_card(cx, &mode)),
        )
        .into_any_element()
    }

    fn render_traffic_card(&self) -> AnyElement {
        let history: Vec<TrafficState> = self.traffic_history.iter().cloned().collect();
        let peak = history
            .iter()
            .map(|sample| sample.down.max(sample.up))
            .max()
            .unwrap_or(0)
            .max(1);
        let mut bars = Vec::new();
        for _ in 0..44usize.saturating_sub(history.len()) {
            bars.push(
                h_flex()
                    .flex_1()
                    .h(px(124.))
                    .items_end()
                    .justify_center()
                    .child(
                        div()
                            .w(px(4.))
                            .h(px(2.))
                            .rounded(px(2.))
                            .bg(rgb(theme::BORDER)),
                    )
                    .into_any_element(),
            );
        }
        for sample in &history {
            let down_h = (((sample.down as f64 / peak as f64) * 118.0).max(2.0)) as f32;
            let up_h = (((sample.up as f64 / peak as f64) * 118.0).max(2.0)) as f32;
            bars.push(
                h_flex()
                    .flex_1()
                    .h(px(124.))
                    .items_end()
                    .justify_center()
                    .gap(px(1.))
                    .child(
                        div()
                            .w(px(3.))
                            .h(px(down_h))
                            .rounded(px(2.))
                            .bg(rgb(theme::ACCENT)),
                    )
                    .child(
                        div()
                            .w(px(3.))
                            .h(px(up_h))
                            .rounded(px(2.))
                            .bg(rgb(theme::INFO)),
                    )
                    .into_any_element(),
            );
        }

        let traffic = &self.snapshot.traffic;
        card()
            .flex_1()
            .min_w(px(0.))
            .h(px(256.))
            .p(px(20.))
            .gap_3()
            .overflow_hidden()
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("实时流量"),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_3()
                            .child(legend_dot(theme::ACCENT, "下载"))
                            .child(legend_dot(theme::INFO, "上传")),
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .h(px(124.))
                    .items_end()
                    .gap(px(2.))
                    .children(bars),
            )
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(theme::MUTED))
                            .child(format!("累计下载 {}", fmt::bytes(traffic.down_total))),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(theme::MUTED))
                            .child(if self.traffic_history.is_empty() {
                                "暂无流量样本".to_string()
                            } else {
                                format!("累计上传 {}", fmt::bytes(traffic.up_total))
                            }),
                    ),
            )
            .into_any_element()
    }

    fn render_mode_card(&self, cx: &mut Context<Self>, current_mode: &str) -> AnyElement {
        let running = self.snapshot.core.phase == CorePhase::Running;
        let mut options = Vec::new();
        for mode in ["rule", "global", "direct"] {
            let active = current_mode == mode;
            let target = mode.to_string();
            let option = v_flex()
                .id(SharedString::from(format!("mode-{mode}")))
                .role(Role::Button)
                .aria_label(format!("切换到{}模式", meow_desktop_core::mode_label(mode)))
                .flex_1()
                .items_center()
                .gap_1()
                .py(px(9.))
                .rounded(px(11.))
                .border_1()
                .border_color(rgb(if active { theme::ACCENT } else { theme::BORDER }))
                .bg(rgb(if active {
                    theme::ACCENT_SOFT
                } else {
                    theme::SURFACE
                }))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, _| {
                    this.core.send(Command::SetMode(target.clone()));
                }))
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(if active { theme::TEXT } else { theme::MUTED }))
                        .child(meow_desktop_core::mode_label(mode)),
                )
                .child(
                    div()
                        .text_size(px(10.))
                        .text_color(rgb(theme::MUTED))
                        .child(fmt::mode_help(mode)),
                )
                .test_support();
            options.push(option.into_any_element());
        }

        let group_name = self.selected_group_name();
        let group = group_name
            .as_deref()
            .and_then(|name| self.snapshot.group(name));
        let group_label = group
            .map(|group| group.name.clone())
            .unwrap_or_else(|| "尚未配置代理组".to_string());
        let now_label = group
            .and_then(|group| self.snapshot.proxy(&group.now))
            .map(|node| {
                format!(
                    "{}  ·  {}",
                    fmt::one_line(&node.name, 14),
                    fmt::delay(node.delay)
                )
            })
            .unwrap_or_else(|| "—".to_string());

        card()
            .w(px(286.))
            .flex_shrink_0()
            .h(px(256.))
            .p(px(20.))
            .gap_3()
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("分流模式"),
                    )
                    .child(
                        div()
                            .text_size(px(10.))
                            .text_color(rgb(theme::MUTED))
                            .child(if running {
                                "点击即时生效"
                            } else {
                                "内核就绪后可切换"
                            }),
                    ),
            )
            .child(h_flex().w_full().gap_2().children(options))
            .child(div().w_full().h(px(1.)).bg(rgb(theme::BORDER)))
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(10.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme::MUTED_LIGHT))
                            .child("当前出口"),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .justify_between()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(fmt::one_line(&group_label, 14)),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(theme::ACCENT_HOVER))
                                    .child(now_label),
                            ),
                    ),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(theme::MUTED))
                    .child("在「代理」页面切换节点并为节点测速。"),
            )
            .into_any_element()
    }

    fn render_proxies(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.snapshot.groups.is_empty() {
            let phase = self.snapshot.core.phase;
            let running = phase == CorePhase::Running;
            let message = match phase {
                CorePhase::Running => {
                    "内核已常驻运行，但当前配置没有返回任何代理组。请确认配置中包含 proxy-groups，或点击刷新。"
                }
                CorePhase::Starting => {
                    "内核正在自动加载配置，完成后会显示代理组与节点；无需手动启动内核。"
                }
                CorePhase::Stopping => "内核正在重新加载，请稍候。",
                CorePhase::Faulted => {
                    "内核没有成功加载，代理配置尚未就绪。请先查看概览页的错误提示，修正后点击“重载内核”。"
                }
                CorePhase::Stopped => {
                    "常驻内核当前未运行。请点击“重载内核”恢复，之后即可浏览代理组与节点。"
                }
            };
            let action = if running {
                Button::new("proxies-refresh")
                    .label("刷新")
                    .on_click(cx.listener(|this, _, _, _| {
                        this.core.send(Command::Refresh);
                    }))
            } else if phase.is_busy() {
                Button::new("proxies-busy").label("正在处理…")
            } else {
                Button::new("proxies-reload-kernel")
                    .primary()
                    .label("重载内核")
                    .on_click(cx.listener(|this, _, _, _| {
                        this.core.send(Command::RestartCore);
                    }))
            };
            return card()
                .size_full()
                .min_h(px(260.))
                .p(px(24.))
                .gap_3()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .text_size(px(30.))
                        .text_color(rgb(theme::MUTED_LIGHT))
                        .child("◌"),
                )
                .child(
                    div()
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("还没有可用的代理组"),
                )
                .child(
                    div()
                        .max_w(px(460.))
                        .text_size(px(12.))
                        .text_color(rgb(theme::MUTED))
                        .child(message),
                )
                .child(action)
                .into_any_element();
        }
        let selected = self.selected_group_name();
        let mut group_rows = Vec::new();
        for group in &self.snapshot.groups {
            if group.hidden {
                continue;
            }
            let name = group.name.clone();
            let active = selected.as_deref() == Some(name.as_str());
            group_rows.push(
                v_flex()
                    .id(SharedString::from(format!("group-{}", group.name)))
                    .role(Role::Button)
                    .aria_label(format!("代理组 {}", group.name))
                    .w_full()
                    .px_3()
                    .py_2()
                    .rounded(px(11.))
                    .gap_1()
                    .cursor_pointer()
                    .bg(rgb(if active {
                        theme::ACCENT_SOFT
                    } else {
                        theme::SURFACE
                    }))
                    .hover(|style| style.bg(rgb(theme::SOFT)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected_group = Some(name.clone());
                        cx.notify();
                    }))
                    .child(
                        h_flex()
                            .w_full()
                            .justify_between()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(if active {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .child(group.name.clone()),
                            )
                            .child(div().w(px(7.)).h(px(7.)).rounded_full().bg(rgb(
                                if group.alive {
                                    theme::SUCCESS
                                } else {
                                    theme::MUTED_LIGHT
                                },
                            ))),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(theme::MUTED))
                            .child(format!("{} · {} 个节点", group.kind, group.all.len())),
                    )
                    .test_support()
                    .into_any_element(),
            );
        }

        let left = card()
            .w(px(246.))
            .h_full()
            .flex_shrink_0()
            // `card()` is a block-level div; without flex column the scroll
            // child's flex_1/min_h(0) cannot bound its height to the viewport.
            .flex()
            .flex_col()
            .p(px(14.))
            .gap_2()
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .px(px(6.))
                    .pt(px(4.))
                    .pb(px(6.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("代理组"),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(theme::MUTED))
                            .child(self.snapshot.groups.len().to_string()),
                    ),
            )
            .child(
                v_flex()
                    .id("groups-scroll")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .gap_1()
                    .children(group_rows),
            );

        let Some(group) = self.current_group() else {
            return left.into_any_element();
        };
        let group_name = group.name.clone();
        let group_kind = group.kind.clone();
        let group_now = group.now.clone();
        let group_count = group.all.len();
        let is_selector = group.is_selector();
        let test_target = group.name.clone();

        let mut node_rows = Vec::new();
        for member in &group.all {
            let node = self
                .snapshot
                .proxy(member)
                .cloned()
                .unwrap_or_else(|| ProxyNode {
                    name: member.clone(),
                    kind: "Unknown".to_string(),
                    alive: false,
                    udp: false,
                    delay: None,
                    history: Vec::new(),
                    provider: String::new(),
                    now: None,
                    all: None,
                    fixed: None,
                    test_url: None,
                    hidden: false,
                });
            let current = group_now == *member;
            let selectable = is_selector && !current;
            let select_group = group_name.clone();
            let select_member = node.name.clone();
            let mut left_click = h_flex()
                .id(SharedString::from(format!(
                    "node-select-{}-{}",
                    group_name, node.name
                )))
                .role(Role::Button)
                .aria_label(format!("选择节点 {}", node.name))
                .flex_1()
                .min_w(px(0.))
                .items_center()
                .gap_3()
                .on_click(cx.listener(move |this, _, _, _| {
                    if selectable {
                        this.core.send(Command::SelectProxy {
                            group: select_group.clone(),
                            proxy: select_member.clone(),
                        });
                    }
                }));
            if selectable {
                left_click = left_click.cursor_pointer();
            }

            let mut name_line = vec![
                div()
                    .w(px(8.))
                    .h(px(8.))
                    .rounded_full()
                    .bg(rgb(if current {
                        theme::ACCENT
                    } else if node.alive {
                        theme::SUCCESS
                    } else {
                        theme::MUTED_LIGHT
                    }))
                    .into_any_element(),
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(node.name.clone())
                    .into_any_element(),
            ];
            if current {
                name_line.push(badge("当前", theme::ACCENT_SOFT, theme::ACCENT_HOVER));
            }
            if !node.provider.is_empty() {
                name_line.push(badge(
                    fmt::one_line(&node.provider, 14),
                    theme::SOFT,
                    theme::MUTED,
                ));
            }
            let protocol = format!(
                "{} · {}",
                if node.udp { "TCP + UDP" } else { "TCP" },
                if node.provider.is_empty() {
                    "内置 / 本地节点"
                } else {
                    "Provider 节点"
                }
            );
            left_click = left_click
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .flex_wrap()
                        .children(name_line),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(theme::MUTED))
                        .child(protocol),
                );

            let delay_target = node.name.clone();
            let delay = node.delay;
            node_rows.push(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_3()
                    .px_3()
                    .py_2()
                    .rounded(px(12.))
                    .bg(rgb(if current {
                        theme::ACCENT_SOFT
                    } else {
                        theme::SURFACE
                    }))
                    .border_1()
                    .border_color(rgb(if current { 0xF0C4A5 } else { theme::BORDER }))
                    .child(left_click.test_support())
                    .child(div().w(px(116.)).flex_shrink_0().child(badge(
                        fmt::one_line(&node.kind, 16),
                        theme::SOFT,
                        theme::MUTED,
                    )))
                    .child(div().w(px(84.)).flex_shrink_0().child(badge(
                        fmt::delay(delay),
                        fmt::delay_soft_bg(delay),
                        fmt::delay_color(delay),
                    )))
                    .child(
                        Button::new(format!("node-delay-{}-{}", group_name, node.name))
                            .ghost()
                            .small()
                            .label("测速")
                            .on_click(cx.listener(move |this, _, _, _| {
                                this.core.send(Command::TestDelay {
                                    target: delay_target.clone(),
                                    group: false,
                                });
                            })),
                    )
                    .into_any_element(),
            );
        }

        let right = v_flex()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .gap_4()
            .child(
                card()
                    .w_full()
                    .p(px(20.))
                    .gap_3()
                    .child(
                        h_flex()
                            .w_full()
                            .justify_between()
                            .items_center()
                            .gap_4()
                            .child(
                                v_flex()
                                    .min_w(px(0.))
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_size(px(20.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(group_name.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(rgb(theme::MUTED))
                                            .child(format!(
                                                "{group_kind} · {group_count} 个节点 · 当前 {}",
                                                fmt::one_line(&group_now, 20)
                                            )),
                                    ),
                            )
                            .child(
                                Button::new(format!("group-delay-{}", group_name))
                                    .primary()
                                    .small()
                                    .label("测试整组延迟")
                                    .on_click(cx.listener(move |this, _, _, _| {
                                        this.core.send(Command::TestDelay {
                                            target: test_target.clone(),
                                            group: true,
                                        });
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(theme::MUTED))
                            .child(if is_selector {
                                "Selector 组：点击节点即可切换当前出口。"
                            } else {
                                "自动组由内核按策略调度；手动选择仅对 Selector 组生效。"
                            }),
                    ),
            )
            .child(
                card()
                    .w_full()
                    .flex_1()
                    .min_h(px(0.))
                    // Make the node card a flex column so nodes-scroll takes
                    // the remaining height and scrolls instead of growing.
                    .flex()
                    .flex_col()
                    .p(px(12.))
                    .gap_2()
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap_3()
                            .px_3()
                            .pt(px(4.))
                            .pb(px(2.))
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(10.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::MUTED_LIGHT))
                                    .child("节点"),
                            )
                            .child(
                                div()
                                    .w(px(116.))
                                    .flex_shrink_0()
                                    .text_size(px(10.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::MUTED_LIGHT))
                                    .child("类型"),
                            )
                            .child(
                                div()
                                    .w(px(84.))
                                    .flex_shrink_0()
                                    .text_size(px(10.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::MUTED_LIGHT))
                                    .child("延迟"),
                            )
                            .child(
                                div()
                                    .w(px(48.))
                                    .flex_shrink_0()
                                    .text_size(px(10.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::MUTED_LIGHT))
                                    .child("操作"),
                            ),
                    )
                    .child(
                        v_flex()
                            .id("nodes-scroll")
                            .flex_1()
                            .min_h(px(0.))
                            .overflow_y_scroll()
                            .gap_1()
                            .children(node_rows),
                    ),
            );

        h_flex()
            .size_full()
            .gap_4()
            .items_start()
            .child(left)
            .child(right)
            .into_any_element()
    }

    fn render_connections(&self, cx: &mut Context<Self>) -> AnyElement {
        let filter = self.connection_filter;
        let connections: Vec<ConnectionView> = self
            .snapshot
            .connections
            .iter()
            .filter(|connection| match filter {
                1 => connection.network.eq_ignore_ascii_case("tcp"),
                2 => connection.network.eq_ignore_ascii_case("udp"),
                _ => true,
            })
            .cloned()
            .collect();

        let mut filter_buttons = Vec::new();
        for (index, label) in [(0u8, "全部"), (1, "TCP"), (2, "UDP")] {
            let active = self.connection_filter == index;
            filter_buttons.push(
                div()
                    .id(SharedString::from(format!("conn-filter-{index}")))
                    .role(Role::Button)
                    .aria_label(format!("连接筛选：{label}"))
                    .px_3()
                    .py_1()
                    .rounded_full()
                    .cursor_pointer()
                    .bg(rgb(if active { theme::ACCENT } else { theme::SOFT }))
                    .text_color(rgb(if active { theme::INK } else { theme::MUTED }))
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.connection_filter = index;
                        cx.notify();
                    }))
                    .child(label)
                    .test_support()
                    .into_any_element(),
            );
        }

        let toolbar = h_flex()
            .w_full()
            .justify_between()
            .items_center()
            .gap_4()
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .children(filter_buttons)
                    .child(
                        div()
                            .ml(px(4.))
                            .text_size(px(11.))
                            .text_color(rgb(theme::MUTED))
                            .child(format!(
                                "活动 {} 条 · 显示 {} 条",
                                self.snapshot.connections.len(),
                                connections.len()
                            )),
                    ),
            )
            .child(
                Button::new("close-all-connections")
                    .ghost()
                    .small()
                    .label("关闭全部连接")
                    .on_click(cx.listener(|this, _, _, _| {
                        this.core.send(Command::CloseAllConnections);
                    })),
            );

        let mut rows = Vec::new();
        for connection in connections.iter().take(200) {
            let id = connection.id.clone();
            let host = connection.display_host();
            let chain = if connection.chains.is_empty() {
                "—".to_string()
            } else {
                connection.chains.join(" → ")
            };
            let rule = if connection.rule_payload.is_empty() {
                connection.rule.clone()
            } else {
                format!("{} · {}", connection.rule, connection.rule_payload)
            };
            rows.push(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_3()
                    .px_3()
                    .py(px(10.))
                    .rounded(px(11.))
                    .bg(rgb(theme::SURFACE))
                    .border_1()
                    .border_color(rgb(theme::BORDER))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(fmt::one_line(&host, 42)),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(theme::MUTED))
                                    .child(fmt::one_line(
                                        &format!(
                                            "{} · {}:{} · {}",
                                            connection.kind,
                                            connection.destination_ip,
                                            connection.destination_port,
                                            chain
                                        ),
                                        68,
                                    )),
                            ),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(theme::TEXT))
                                    .child(fmt::one_line(&rule, 34)),
                            )
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .text_color(rgb(theme::MUTED))
                                    .child(format!("入站 {}", connection.inbound)),
                            ),
                    )
                    .child(
                        v_flex()
                            .w(px(106.))
                            .flex_shrink_0()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(theme::INFO))
                                    .child(format!("↓ {}", fmt::bytes(connection.download))),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(theme::ACCENT_HOVER))
                                    .child(format!("↑ {}", fmt::bytes(connection.upload))),
                            ),
                    )
                    .child(
                        Button::new(format!("close-connection-{id}"))
                            .ghost()
                            .small()
                            .label("关闭")
                            .on_click(cx.listener(move |this, _, _, _| {
                                this.core.send(Command::CloseConnection(id.clone()));
                            })),
                    )
                    .into_any_element(),
            );
        }

        let list = if rows.is_empty() {
            empty_state(
                "目前没有活动连接",
                "当有应用通过 Mixed / HTTP / SOCKS 端口发起代理请求时，连接会实时出现在这里。",
            )
        } else {
            v_flex()
                .id("connections-scroll")
                .w_full()
                .flex_1()
                .min_h(px(0.))
                .overflow_y_scroll()
                .gap_2()
                .children(rows)
                .into_any_element()
        };

        v_flex()
            .size_full()
            .gap_3()
            .child(toolbar)
            .child(list)
            .into_any_element()
    }

    fn render_rules(&self, cx: &mut Context<Self>) -> AnyElement {
        let query = self.rule_search.read(cx).value().to_lowercase();
        let filtered: Vec<&RuleView> = self
            .snapshot
            .rules
            .iter()
            .filter(|rule| {
                query.is_empty()
                    || rule.kind.to_lowercase().contains(&query)
                    || rule.payload.to_lowercase().contains(&query)
                    || rule.proxy.to_lowercase().contains(&query)
            })
            .collect();

        let toolbar = h_flex()
            .w_full()
            .items_center()
            .gap_3()
            .child(
                div().w(px(330.)).child(
                    Input::new(&self.rule_search)
                        .small()
                        .accessibility_id("rule-search"),
                ),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(theme::MUTED))
                    .child(format!(
                        "共 {} 条规则 · 匹配 {} 条",
                        self.snapshot.rules.len(),
                        filtered.len()
                    )),
            );

        let mut rows = Vec::new();
        for (position, rule) in filtered.iter().take(300).enumerate() {
            rows.push(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_3()
                    .px_3()
                    .py_2()
                    .rounded(px(9.))
                    .bg(rgb(if position % 2 == 0 {
                        theme::SURFACE
                    } else {
                        theme::SURFACE_ALT
                    }))
                    .child(
                        div()
                            .w(px(38.))
                            .flex_shrink_0()
                            .text_size(px(10.))
                            .font_family(theme::MONO)
                            .text_color(rgb(theme::MUTED_LIGHT))
                            .child(format!("{}", rule.index + 1)),
                    )
                    .child(div().w(px(130.)).flex_shrink_0().child(badge(
                        fmt::rule_kind(&rule.kind),
                        theme::SOFT,
                        theme::MUTED,
                    )))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_size(px(12.))
                            .font_family(theme::MONO)
                            .text_color(rgb(if rule.disabled {
                                theme::MUTED_LIGHT
                            } else {
                                theme::TEXT
                            }))
                            .child(fmt::one_line(
                                if rule.payload.is_empty() {
                                    "（空）"
                                } else {
                                    &rule.payload
                                },
                                54,
                            )),
                    )
                    .child(div().w(px(120.)).flex_shrink_0().child(badge(
                        fmt::one_line(&rule.proxy, 16),
                        if rule.disabled {
                            theme::SOFT
                        } else {
                            theme::ACCENT_SOFT
                        },
                        if rule.disabled {
                            theme::MUTED
                        } else {
                            theme::ACCENT_HOVER
                        },
                    )))
                    .child(
                        div()
                            .w(px(64.))
                            .flex_shrink_0()
                            .text_size(px(11.))
                            .text_color(rgb(theme::MUTED))
                            .child(format!("命中 {}", rule.hit_count)),
                    )
                    .into_any_element(),
            );
        }

        let body = if rows.is_empty() {
            empty_state(
                "没有匹配的规则",
                "内核尚未返回规则，或当前搜索条件没有命中任何条目。",
            )
        } else {
            v_flex()
                .id("rules-scroll")
                .w_full()
                .flex_1()
                .min_h(px(0.))
                .overflow_y_scroll()
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap_3()
                        .px_3()
                        .py_2()
                        .child(
                            div()
                                .w(px(38.))
                                .flex_shrink_0()
                                .text_size(px(10.))
                                .text_color(rgb(theme::MUTED_LIGHT))
                                .child("#"),
                        )
                        .child(
                            div()
                                .w(px(130.))
                                .flex_shrink_0()
                                .text_size(px(10.))
                                .text_color(rgb(theme::MUTED_LIGHT))
                                .child("类型"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(10.))
                                .text_color(rgb(theme::MUTED_LIGHT))
                                .child("内容"),
                        )
                        .child(
                            div()
                                .w(px(120.))
                                .flex_shrink_0()
                                .text_size(px(10.))
                                .text_color(rgb(theme::MUTED_LIGHT))
                                .child("策略"),
                        )
                        .child(
                            div()
                                .w(px(64.))
                                .flex_shrink_0()
                                .text_size(px(10.))
                                .text_color(rgb(theme::MUTED_LIGHT))
                                .child("统计"),
                        ),
                )
                .child(v_flex().w_full().gap_1().children(rows))
                .into_any_element()
        };

        let mut root = v_flex().size_full().gap_3().child(toolbar).child(
            card()
                .flex_1()
                .min_h(px(0.))
                .p(px(10.))
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(body),
        );
        if filtered.len() > 300 {
            root = root.child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(theme::MUTED))
                    .child("仅显示前 300 条规则，请使用搜索缩小范围。"),
            );
        }
        root.into_any_element()
    }

    fn render_logs(&self, cx: &mut Context<Self>) -> AnyElement {
        let query = self.log_search.read(cx).value().to_lowercase();
        let filter = self.log_level_filter;
        let mut filter_buttons = Vec::new();
        for (index, label) in [(0u8, "全部"), (1, "Info+"), (2, "警告+"), (3, "错误")] {
            let active = filter == index;
            filter_buttons.push(
                div()
                    .id(SharedString::from(format!("log-filter-{index}")))
                    .role(Role::Button)
                    .aria_label(format!("日志级别：{label}"))
                    .px_3()
                    .py_1()
                    .rounded_full()
                    .cursor_pointer()
                    .bg(rgb(if active { theme::ACCENT } else { theme::SOFT }))
                    .text_color(rgb(if active { theme::INK } else { theme::MUTED }))
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.log_level_filter = index;
                        cx.notify();
                    }))
                    .child(label)
                    .test_support()
                    .into_any_element(),
            );
        }

        let toolbar = h_flex()
            .w_full()
            .justify_between()
            .items_center()
            .gap_3()
            .child(h_flex().items_center().gap_2().children(filter_buttons))
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div().w(px(240.)).child(
                            Input::new(&self.log_search)
                                .small()
                                .accessibility_id("log-search"),
                        ),
                    )
                    .child(
                        Button::new("logs-pause")
                            .ghost()
                            .small()
                            .label(if self.log_paused { "继续" } else { "暂停" })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.log_paused = !this.log_paused;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("logs-clear")
                            .ghost()
                            .small()
                            .label("清空")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.logs.clear();
                                cx.notify();
                            })),
                    ),
            );

        let mut rows = Vec::new();
        let filtered: Vec<&LogEntry> = self
            .logs
            .iter()
            .rev()
            .filter(|entry| log_passes(entry, filter))
            .filter(|entry| {
                query.is_empty()
                    || entry.message.to_lowercase().contains(&query)
                    || entry.source.to_lowercase().contains(&query)
            })
            .take(400)
            .collect();
        for (position, entry) in filtered.iter().enumerate() {
            let level_color = fmt::log_level_color(entry.level);
            rows.push(
                h_flex()
                    .w_full()
                    .items_start()
                    .gap_3()
                    .px_3()
                    .py(px(6.))
                    .rounded(px(8.))
                    .bg(rgb(if position % 2 == 0 {
                        theme::SURFACE
                    } else {
                        theme::SURFACE_ALT
                    }))
                    .child(
                        div()
                            .w(px(62.))
                            .flex_shrink_0()
                            .text_size(px(11.))
                            .font_family(theme::MONO)
                            .text_color(rgb(theme::MUTED_LIGHT))
                            .child(fmt::clock(&entry.time)),
                    )
                    .child(
                        div()
                            .w(px(48.))
                            .flex_shrink_0()
                            .text_size(px(10.))
                            .font_family(theme::MONO)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(level_color))
                            .child(fmt::log_level_label(entry.level)),
                    )
                    .child(
                        div()
                            .w(px(46.))
                            .flex_shrink_0()
                            .text_size(px(10.))
                            .text_color(rgb(theme::MUTED_LIGHT))
                            .child(entry.source.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_size(px(12.))
                            .font_family(theme::MONO)
                            .text_color(rgb(theme::TEXT))
                            .child(entry.message.clone()),
                    )
                    .into_any_element(),
            );
        }

        let list: AnyElement = if rows.is_empty() {
            empty_state(
                if self.snapshot.core.phase == CorePhase::Running {
                    "暂无日志"
                } else {
                    "内核未运行"
                },
                if self.log_paused {
                    "日志流已暂停，点击“继续”恢复接收。"
                } else {
                    "启动代理后，内核运行日志会实时显示在这里。"
                },
            )
        } else {
            v_flex()
                .id("logs-scroll")
                .w_full()
                .flex_1()
                .min_h(px(0.))
                .overflow_y_scroll()
                .gap_1()
                .children(rows)
                .into_any_element()
        };

        v_flex()
            .size_full()
            .gap_3()
            .child(toolbar)
            .child(
                card()
                    .flex_1()
                    .min_h(px(0.))
                    .p(px(10.))
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(list),
            )
            .into_any_element()
    }

    fn render_profiles(&self, cx: &mut Context<Self>) -> AnyElement {
        let active_id = self.snapshot.active_profile.clone();
        let profiles = self.snapshot.profiles.clone();
        let mut profile_cards = Vec::new();
        for profile in profiles {
            profile_cards.push(self.render_profile_card(profile, active_id.as_deref(), cx));
        }

        let left = v_flex()
            .id("profiles-scroll")
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .overflow_y_scroll()
            .gap_3()
            .pr(px(4.))
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("配置档案"),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(theme::MUTED))
                            .child(format!("{} 份", self.snapshot.profiles.len())),
                    ),
            )
            .children(profile_cards);

        let import_card = card()
            .id("import-scroll")
            .w(px(392.))
            .flex_shrink_0()
            .h_full()
            .overflow_y_scroll()
            .p(px(20.))
            .gap_3()
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("导入配置档案"),
                    )
                    .child(
                        Button::new("profiles-sample-reset")
                            .ghost()
                            .small()
                            .label("重置示例")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.profile_name.update(cx, |state, cx| {
                                    state.set_value("我的本地代理", window, cx);
                                });
                                this.profile_yaml.update(cx, |state, cx| {
                                    state.set_value(sample_profile_yaml(), window, cx);
                                });
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(theme::MUTED))
                    .child("从 .yml / .yaml 文件导入，或在下方粘贴标准 Clash / meow YAML。导入与启动前都会做离线校验。"),
            )
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("profiles-pick-file")
                            .small()
                            .label("选择 YAML 文件…")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.pick_yaml_file(cx);
                            })),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(theme::MUTED_LIGHT))
                            .child("支持 Clash / meow 的 .yml、.yaml 文件"),
                    ),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme::MUTED))
                            .child("配置名称"),
                    )
                    .child(
                        Input::new(&self.profile_name)
                            .small()
                            .accessibility_id("profile-name"),
                    ),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_h(px(0.))
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme::MUTED))
                            .child("YAML 配置"),
                    )
                    .child(
                        Textarea::new(&self.profile_yaml)
                            .h(px(190.))
                            .accessibility_id("profile-yaml")
                            .aria_label("YAML 配置内容"),
                    ),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap_2()
                    .p(px(12.))
                    .rounded(px(12.))
                    .bg(rgb(theme::SOFT))
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme::TEXT))
                            .child("安全默认值"),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(theme::MUTED))
                            .child("MVP 只启用本地 HTTP/SOCKS 代理。script、module、mitm、TUN、自定义 listeners 与额外控制端口会被拒绝；allow-lan 会在运行时醒目提示。"),
                    ),
            )
            .child(
                Button::new("profiles-import")
                    .primary()
                    .label("导入到档案库")
                    .on_click(cx.listener(|this, _, _, cx| {
                        let name = this.profile_name.read(cx).value().to_string();
                        let yaml = this.profile_yaml.read(cx).value().to_string();
                        this.core.send(Command::ImportProfile { name, yaml });
                    })),
            );

        h_flex()
            .size_full()
            .gap_4()
            .items_start()
            .child(left)
            .child(import_card)
            .into_any_element()
    }

    fn render_profile_card(
        &self,
        profile: ProfileSummary,
        active_id: Option<&str>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_active = active_id == Some(profile.id.as_str());
        let id_for_use = profile.id.clone();
        let id_for_restore = profile.id.clone();
        let id_for_delete = profile.id.clone();
        let mut badges = Vec::new();
        badges.push(
            div()
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(profile.name.clone())
                .into_any_element(),
        );
        if is_active {
            badges.push(badge("当前使用", theme::SUCCESS_SOFT, theme::SUCCESS));
        }
        if profile.has_last_good {
            badges.push(badge("有可用备份", theme::SOFT, theme::MUTED));
        }

        let mut actions = Vec::new();
        if is_active {
            actions.push(
                div()
                    .px_3()
                    .py(px(6.))
                    .rounded(px(8.))
                    .bg(rgb(theme::ACCENT_SOFT))
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(theme::ACCENT_HOVER))
                    .child("正在使用")
                    .into_any_element(),
            );
        } else {
            actions.push(
                Button::new(format!("profile-use-{id_for_use}"))
                    .primary()
                    .small()
                    .label("使用此配置")
                    .on_click(cx.listener(move |this, _, _, _| {
                        this.core.send(Command::ActivateProfile(id_for_use.clone()));
                    }))
                    .into_any_element(),
            );
        }
        if profile.has_last_good {
            actions.push(
                Button::new(format!("profile-restore-{id_for_restore}"))
                    .ghost()
                    .small()
                    .label("恢复上次可用")
                    .on_click(cx.listener(move |this, _, _, _| {
                        this.core
                            .send(Command::RestoreLastGood(id_for_restore.clone()));
                    }))
                    .into_any_element(),
            );
        }
        if !is_active {
            actions.push(
                Button::new(format!("profile-delete-{id_for_delete}"))
                    .ghost()
                    .small()
                    .label("删除")
                    .on_click(cx.listener(move |this, _, _, _| {
                        this.core
                            .send(Command::DeleteProfile(id_for_delete.clone()));
                    }))
                    .into_any_element(),
            );
        }

        card()
            .w_full()
            .p(px(16.))
            .gap_2()
            .child(h_flex().items_center().gap_2().flex_wrap().children(badges))
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(theme::MUTED))
                    .child(fmt::profile_meta(&profile)),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .flex_wrap()
                    .children(actions),
            )
            .into_any_element()
    }
}

impl Render for AppView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let notices = self.render_notices(cx);
        let page = match self.page {
            Page::Overview => self.render_overview(cx),
            Page::Proxies => self.render_proxies(cx),
            Page::Connections => self.render_connections(cx),
            Page::Rules => self.render_rules(cx),
            Page::Logs => self.render_logs(cx),
            Page::Profiles => self.render_profiles(cx),
        };

        h_flex()
            .size_full()
            .bg(rgb(theme::CANVAS))
            .text_color(rgb(theme::TEXT))
            .child(self.render_sidebar(cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    .child(self.render_header(cx))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_h(px(0.))
                            .px(px(28.))
                            .pb(px(22.))
                            .gap_2()
                            .children(notices)
                            .child(div().flex_1().min_h(px(0.)).child(page)),
                    ),
            )
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn show_main_window(cx: &mut App) {
    crate::tray::unhide_application();
    cx.activate(true);
    for window in cx.windows() {
        let _ = window.update(cx, |_, window, _| {
            window.activate_window();
        });
    }
}

fn default_group_name(snapshot: &AppSnapshot) -> Option<String> {
    snapshot
        .groups
        .iter()
        .find(|group| !group.hidden && !group.name.eq_ignore_ascii_case("GLOBAL"))
        .or_else(|| snapshot.groups.iter().find(|group| !group.hidden))
        .or_else(|| snapshot.groups.first())
        .map(|group| group.name.clone())
}

fn card() -> Div {
    div()
        .bg(rgb(theme::SURFACE))
        .border_1()
        .border_color(rgb(theme::BORDER))
        .rounded(px(18.))
}

fn badge(label: impl Into<SharedString>, bg: u32, fg: u32) -> AnyElement {
    div()
        .flex_shrink_0()
        .px(px(8.))
        .py(px(3.))
        .rounded_full()
        .bg(rgb(bg))
        .text_color(rgb(fg))
        .text_size(px(10.))
        .font_weight(FontWeight::MEDIUM)
        .child(label.into())
        .into_any_element()
}

fn hero_chip(text: String, fg: u32, bg: u32) -> AnyElement {
    div()
        .px(px(10.))
        .py(px(5.))
        .rounded_full()
        .bg(rgb(bg))
        .text_color(rgb(fg))
        .text_size(px(11.))
        .child(text)
        .into_any_element()
}

fn legend_dot(color: u32, label: &'static str) -> AnyElement {
    h_flex()
        .items_center()
        .gap_1()
        .child(div().w(px(7.)).h(px(7.)).rounded_full().bg(rgb(color)))
        .child(
            div()
                .text_size(px(11.))
                .text_color(rgb(theme::MUTED))
                .child(label),
        )
        .into_any_element()
}

fn stat_card(label: &'static str, value: String, detail: String) -> AnyElement {
    card()
        .flex_1()
        .min_w(px(0.))
        .p(px(16.))
        .gap_1()
        .child(
            div()
                .text_size(px(11.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(theme::MUTED))
                .child(label),
        )
        .child(
            div()
                .text_size(px(22.))
                .font_weight(FontWeight::BOLD)
                .text_color(rgb(theme::TEXT))
                .child(value),
        )
        .child(
            div()
                .text_size(px(11.))
                .text_color(rgb(theme::MUTED_LIGHT))
                .child(detail),
        )
        .into_any_element()
}

fn empty_state(title: &'static str, message: &'static str) -> AnyElement {
    card()
        .w_full()
        .h_full()
        .min_h(px(220.))
        .p(px(24.))
        .gap_2()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .child(
            div()
                .text_size(px(32.))
                .text_color(rgb(theme::MUTED_LIGHT))
                .child("◌"),
        )
        .child(
            div()
                .text_size(px(15.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(theme::TEXT))
                .child(title),
        )
        .child(
            div()
                .text_size(px(12.))
                .text_color(rgb(theme::MUTED))
                .child(message),
        )
        .into_any_element()
}

fn log_passes(entry: &LogEntry, filter: u8) -> bool {
    match filter {
        1 => entry.level != meow_desktop_core::LogLevel::Debug,
        2 => matches!(
            entry.level,
            meow_desktop_core::LogLevel::Warning | meow_desktop_core::LogLevel::Error
        ),
        3 => entry.level == meow_desktop_core::LogLevel::Error,
        _ => true,
    }
}
