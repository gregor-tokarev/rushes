//! Status colours that stay legible in light and dark themes.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{App, Hsla};

pub const TEXT_CONTRAST: f32 = 4.5;

pub fn warning_text(cx: &App) -> Hsla {
    readable_on(cx.theme().warning, cx.theme().background)
}

pub fn warning_badge(surface: Hsla, cx: &App) -> (Hsla, Hsla) {
    let fill = cx.theme().warning.opacity(0.2);
    (fill, readable_on(cx.theme().warning, surface.blend(fill)))
}

pub fn readable_on(color: Hsla, background: Hsla) -> Hsla {
    let darken = luminance(background) > 0.18;
    let mut readable = Hsla { a: 1., ..color };
    for _ in 0..100 {
        if contrast_ratio(readable, background) >= TEXT_CONTRAST {
            break;
        }
        readable.l = if darken { (readable.l - 0.01).max(0.) } else { (readable.l + 0.01).min(1.) };
    }
    readable
}

fn contrast_ratio(a: Hsla, b: Hsla) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

fn luminance(color: Hsla) -> f32 {
    let rgb = color.to_rgb();
    let linear = |c: f32| if c <= 0.040_45 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
    0.2126 * linear(rgb.r) + 0.7152 * linear(rgb.g) + 0.0722 * linear(rgb.b)
}
