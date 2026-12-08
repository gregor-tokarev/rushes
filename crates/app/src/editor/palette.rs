//! Colors of editor surfaces, resolved from the active theme.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{App, Hsla};

use crate::ui::contrast::readable_on;

#[derive(Clone, Copy, Debug)]
pub struct EditorPalette {
    pub text: Hsla,
    pub muted: Hsla,
    pub placeholder: Hsla,
    pub link: Hsla,
    pub selected: Hsla,
    pub rule: Hsla,
    pub drop_indicator: Hsla,
    pub surface: Hsla,
    pub quote_bar: Hsla,
    pub talking_point: CueColors,
    pub broll: CueColors,
    pub onscreen: CueColors,
}

#[derive(Clone, Copy, Debug)]
pub struct CueColors {
    pub fill: Hsla,
    pub label: Hsla,
}

impl CueColors {
    fn new(accent: Hsla, page: Hsla) -> Self {
        let fill = accent.opacity(0.1);
        Self { fill, label: readable_on(accent, page.blend(fill)) }
    }
}

impl EditorPalette {
    pub fn new(cx: &App) -> Self {
        let theme = cx.theme();
        Self {
            text: theme.foreground,
            muted: theme.muted_foreground,
            placeholder: theme.muted_foreground.opacity(0.6),
            link: theme.link,
            selected: theme.selection,
            rule: theme.border,
            drop_indicator: theme.drag_border,
            surface: theme.muted,
            quote_bar: theme.foreground,
            talking_point: CueColors::new(theme.green, theme.background),
            broll: CueColors::new(theme.blue, theme.background),
            onscreen: CueColors::new(theme.magenta, theme.background),
        }
    }
}
