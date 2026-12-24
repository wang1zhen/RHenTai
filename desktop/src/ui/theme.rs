use crate::settings::Appearance;
use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::*;

/// Applies the light or dark palette; `System` follows the desktop.
pub fn apply(appearance: Appearance, window: &Window, cx: &mut App) {
    let mode = match appearance {
        Appearance::Light => ThemeMode::Light,
        Appearance::Dark => ThemeMode::Dark,
        Appearance::System => window.appearance().into(),
    };
    Theme::change(mode, None, cx);
    let dark = mode.is_dark();
    let pick = |light: u32, night: u32| -> Hsla { rgb(if dark { night } else { light }).into() };
    let (background, surface) = (pick(0xf8f9f4, 0x101510), pick(0xeef2e9, 0x1a211a));
    let (text, faint) = (pick(0x1a1d19, 0xe0e4db), pick(0x5b6358, 0xa3ab9e));
    let (primary, on_primary) = (pick(0x316942, 0x9ad5a7), pick(0xffffff, 0x00391a));
    let (hover, active) = (pick(0x3d7a4f, 0xaee3ba), pick(0x265536, 0x82c091));
    let (soft, soft_hover) = (pick(0xdfe7da, 0x263027), pick(0xd2dccb, 0x303c31));
    let border = pick(0xd3dacd, 0x353f35);
    let (danger, on_danger) = (pick(0xba1a1a, 0xffb4ab), pick(0xffffff, 0x690005));
    Theme::update(cx, |theme| {
        let c = &mut theme.colors;
        c.background = background;
        c.foreground = text;
        c.muted_foreground = faint;
        c.muted = soft;
        c.border = border;
        c.input = border;
        c.ring = primary;
        c.caret = primary;
        c.group_box = surface;
        c.group_box_foreground = text;
        c.sidebar = surface;
        c.sidebar_foreground = text;
        c.sidebar_border = border;
        c.popover = surface;
        c.popover_foreground = text;
        c.list = surface;
        c.accent = soft;
        c.accent_foreground = text;
        c.primary = primary;
        c.primary_foreground = on_primary;
        c.primary_hover = hover;
        c.primary_active = active;
        c.button_primary = primary;
        c.button_primary_foreground = on_primary;
        c.button_primary_hover = hover;
        c.button_primary_active = active;
        c.button = soft;
        c.button_foreground = text;
        c.button_hover = soft_hover;
        c.button_active = soft_hover;
        c.secondary = soft;
        c.secondary_foreground = text;
        c.secondary_hover = soft_hover;
        c.secondary_active = soft_hover;
        c.button_secondary = soft;
        c.button_secondary_foreground = text;
        c.button_secondary_hover = soft_hover;
        c.button_secondary_active = soft_hover;
        c.danger = danger;
        c.danger_foreground = on_danger;
        c.button_danger = danger;
        c.button_danger_foreground = on_danger;
        c.progress_bar = primary;
        c.link = primary;
    });
}
