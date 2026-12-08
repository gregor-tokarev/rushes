//! Appearance: embedded UI font, theme mode and danger-button contrast.

use std::borrow::Cow;

use gpui_kit::component::{Colorize as _, Theme, ThemeMode as KitThemeMode};
use gpui_kit::{App, Window};
use rushes_core::settings::ThemeMode;

use crate::ui::contrast::readable_on;

const UI_FONT: &str = "Inter";
const UI_FONT_FILES: [&[u8]; 5] = [
    include_bytes!("../../assets/fonts/Inter-Regular.ttf"),
    include_bytes!("../../assets/fonts/Inter-Medium.ttf"),
    include_bytes!("../../assets/fonts/Inter-SemiBold.ttf"),
    include_bytes!("../../assets/fonts/Inter-Bold.ttf"),
    include_bytes!("../../assets/fonts/Inter-Italic.ttf"),
];

pub fn register_fonts(cx: &mut App) {
    let fonts = UI_FONT_FILES.iter().map(|bytes| Cow::Borrowed(*bytes)).collect();
    if let Err(error) = cx.text_system().add_fonts(fonts) {
        log_line!("rushes: cannot load the embedded UI font: {error}");
    }
}

pub fn apply_theme(mode: ThemeMode, window: Option<&mut Window>, cx: &mut App) {
    match mode {
        ThemeMode::Light => Theme::change(KitThemeMode::Light, None, cx),
        ThemeMode::Dark => Theme::change(KitThemeMode::Dark, None, cx),
        ThemeMode::System => Theme::sync_system_appearance(window, cx),
    }
    Theme::update(cx, |theme| {
        readable_danger_text(theme);
        solid_danger_buttons(theme);
    });
    let has_ui_font = cx.text_system().all_font_names().iter().any(|name| name == UI_FONT);
    if has_ui_font && Theme::global(cx).font_family != UI_FONT {
        Theme::update(cx, |theme| theme.font_family = UI_FONT.into());
    }
}

fn readable_danger_text(theme: &mut Theme) {
    let mut danger = theme.danger;
    for _ in 0..10 {
        let before = danger;
        for surface in [theme.background, theme.popover] {
            for behind in [surface, surface.blend(danger.opacity(0.2))] {
                danger = readable_on(danger, behind);
            }
        }
        if danger == before {
            break;
        }
    }
    theme.colors.danger = danger;
}

fn solid_danger_buttons(theme: &mut Theme) {
    let light = if theme.background.l > theme.foreground.l { theme.background } else { theme.foreground };
    let fill = readable_on(theme.danger, light);
    theme.colors.button_danger = fill;
    theme.colors.button_danger_foreground = light;
    theme.colors.button_danger_hover = fill.darken(0.1);
    theme.colors.button_danger_active = fill.darken(0.2);
}
