//! Warm, paper-like visual identity for Meow Desktop.

use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::{App, px, rgb};

pub const CANVAS: u32 = 0xF4F1EA;
pub const SURFACE: u32 = 0xFFFDF9;
pub const SURFACE_ALT: u32 = 0xFAF7F1;
pub const INK: u32 = 0x202329;
pub const INK_SOFT: u32 = 0x2C3038;
pub const CREAM: u32 = 0xF8F4EC;
pub const TEXT: u32 = 0x22252B;
pub const MUTED: u32 = 0x77736B;
pub const MUTED_LIGHT: u32 = 0xA8A39A;
pub const BORDER: u32 = 0xE6E0D5;
pub const SOFT: u32 = 0xEFEAE1;
pub const ACCENT: u32 = 0xF08A54;
pub const ACCENT_HOVER: u32 = 0xE77A41;
pub const ACCENT_SOFT: u32 = 0xFAE4D6;
pub const SUCCESS: u32 = 0x2E9D73;
pub const SUCCESS_SOFT: u32 = 0xE3F3EC;
pub const WARNING: u32 = 0xC58A2B;
pub const WARNING_SOFT: u32 = 0xFAF0DA;
pub const DANGER: u32 = 0xCF5D52;
pub const DANGER_SOFT: u32 = 0xF9E3E0;
pub const INFO: u32 = 0x4E78C4;
pub const INFO_SOFT: u32 = 0xE8EEF9;

pub const MONO: &str = if cfg!(target_os = "macos") {
    "Menlo"
} else if cfg!(target_os = "windows") {
    "Consolas"
} else {
    "DejaVu Sans Mono"
};

pub fn install(cx: &mut App) {
    Theme::change(ThemeMode::Light, None, cx);
    // `Theme::update` is required instead of mutating the global directly:
    // GPUI Kit's controls paint from the cached semantic tokens
    // (`tokens.button_primary`, ...), and only the update path reconciles
    // those tokens with the legacy colour fields below.
    Theme::update(cx, |theme| {
        theme.radius = px(11.);
        theme.radius_lg = px(18.);
        theme.font_size = px(14.);

        theme.background = rgb(CANVAS).into();
        theme.foreground = rgb(TEXT).into();
        theme.border = rgb(BORDER).into();
        theme.input = rgb(SURFACE).into();
        theme.muted = rgb(SOFT).into();
        theme.muted_foreground = rgb(MUTED).into();
        theme.secondary = rgb(SOFT).into();
        theme.secondary_hover = rgb(BORDER).into();
        theme.secondary_active = rgb(BORDER).into();
        theme.secondary_foreground = rgb(TEXT).into();
        theme.accent = rgb(ACCENT_SOFT).into();
        theme.accent_foreground = rgb(INK).into();
        theme.popover = rgb(SURFACE).into();
        theme.popover_foreground = rgb(TEXT).into();
        theme.sidebar = rgb(INK).into();
        theme.sidebar_foreground = rgb(CREAM).into();
        theme.selection = rgb(ACCENT).opacity(0.25).into();
        theme.colors.list = rgb(SURFACE).into();
        theme.colors.list_even = rgb(SURFACE).into();
        theme.colors.list_head = rgb(SOFT).into();
        theme.colors.list_hover = rgb(SURFACE_ALT).into();

        theme.primary = rgb(ACCENT).into();
        theme.primary_hover = rgb(ACCENT_HOVER).into();
        theme.primary_active = rgb(0xDC6D35).into();
        theme.primary_foreground = rgb(INK).into();
        theme.ring = rgb(ACCENT).into();
        theme.button_primary = rgb(ACCENT).into();
        theme.button_primary_hover = rgb(ACCENT_HOVER).into();
        theme.button_primary_active = rgb(0xDC6D35).into();
        theme.button_primary_foreground = rgb(INK).into();
        theme.button = rgb(SURFACE).into();
        theme.button_hover = rgb(SOFT).into();
        theme.button_active = rgb(SOFT).into();
        theme.button_foreground = rgb(TEXT).into();
        theme.danger = rgb(DANGER).into();
        theme.danger_hover = rgb(0xC34F44).into();
        theme.danger_active = rgb(0xB3463C).into();
        theme.danger_foreground = rgb(0xFFFFFF).into();
        theme.button_danger = rgb(DANGER).into();
        theme.button_danger_hover = rgb(0xC34F44).into();
        theme.button_danger_active = rgb(0xB3463C).into();
        theme.button_danger_foreground = rgb(0xFFFFFF).into();
        theme.success = rgb(SUCCESS).into();
        theme.button_success = rgb(SUCCESS).into();
        theme.button_success_foreground = rgb(0xFFFFFF).into();
        theme.button_success_hover = rgb(0x278A64).into();
        theme.button_success_active = rgb(0x217A58).into();
        theme.scrollbar = rgb(0xD8D1C5).opacity(0.4).into();
        theme.scrollbar_thumb = rgb(0xC9C1B4).into();
        theme.scrollbar_thumb_hover = rgb(0xADA493).into();
    });
}
