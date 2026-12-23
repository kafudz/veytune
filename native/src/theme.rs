//! Colour themes. Every UI colour comes from the active [`Palette`];
//! only overlays drawn on top of video or thumbnails (scrims, badges,
//! the brand mark) stay fixed.

use eframe::egui::{self, Color32, Stroke};
use std::sync::atomic::{AtomicUsize, Ordering};

pub struct Palette {
    /// Stable identifier stored in settings.
    pub id: &'static str,
    pub name: &'static str,
    pub light: bool,
    pub bar: Color32,
    pub window: Color32,
    pub panel: Color32,
    pub extreme: Color32,
    pub button: Color32,
    pub button_hover: Color32,
    pub card: Color32,
    pub border: Color32,
    pub input: Color32,
    pub chip: Color32,
    pub chip_hover: Color32,
    pub placeholder: Color32,
    pub text: Color32,
    pub text_dim: Color32,
    pub text_muted: Color32,
    /// Fill for selected/primary controls; `text` must be readable on it.
    pub accent: Color32,
    pub error: Color32,
    pub success: Color32,
    pub link: Color32,
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

/// Selectable themes; the first is the default.
pub static THEMES: [Palette; 6] = [
    Palette {
        id: "dark",
        name: "Dark",
        light: false,
        bar: rgb(0x0F0F0F),
        window: rgb(0x17181D),
        panel: rgb(0x0A0A0A),
        extreme: rgb(0x0D0E11),
        button: rgb(0x3C3C3C),
        button_hover: rgb(0x464646),
        card: rgb(0x18191E),
        border: rgb(0x2A2C34),
        input: rgb(0x121212),
        chip: rgb(0x272727),
        chip_hover: rgb(0x3E3E3E),
        placeholder: rgb(0x1F1F1F),
        text: rgb(0xF1F1F1),
        text_dim: rgb(0xAAAAAA),
        text_muted: rgb(0x8C8C8C),
        accent: rgb(0xAC2C36),
        error: rgb(0xFF786E),
        success: rgb(0x64BE87),
        link: rgb(0x96AAD7),
    },
    Palette {
        id: "light",
        name: "Light",
        light: true,
        bar: rgb(0xFFFFFF),
        window: rgb(0xFFFFFF),
        panel: rgb(0xF6F6F7),
        extreme: rgb(0xEAEAEE),
        button: rgb(0xE6E6E9),
        button_hover: rgb(0xD9D9DE),
        card: rgb(0xFFFFFF),
        border: rgb(0xD5D6DB),
        input: rgb(0xFFFFFF),
        chip: rgb(0xEBEBEE),
        chip_hover: rgb(0xDCDCE1),
        placeholder: rgb(0xE4E4E7),
        text: rgb(0x141416),
        text_dim: rgb(0x45464C),
        text_muted: rgb(0x5F6068),
        accent: rgb(0xF2B1B7),
        error: rgb(0xB3261E),
        success: rgb(0x1B6E43),
        link: rgb(0x1D55B0),
    },
    Palette {
        id: "black",
        name: "Black",
        light: false,
        bar: rgb(0x000000),
        window: rgb(0x0A0A0A),
        panel: rgb(0x000000),
        extreme: rgb(0x000000),
        button: rgb(0x222222),
        button_hover: rgb(0x303030),
        card: rgb(0x0C0C0C),
        border: rgb(0x262626),
        input: rgb(0x080808),
        chip: rgb(0x1A1A1A),
        chip_hover: rgb(0x2C2C2C),
        placeholder: rgb(0x121212),
        text: rgb(0xEDEDED),
        text_dim: rgb(0xA8A8A8),
        text_muted: rgb(0x858585),
        accent: rgb(0xA3222D),
        error: rgb(0xFF786E),
        success: rgb(0x64BE87),
        link: rgb(0x8FB0F0),
    },
    Palette {
        id: "nord",
        name: "Nord",
        light: false,
        bar: rgb(0x272C36),
        window: rgb(0x2E3440),
        panel: rgb(0x2E3440),
        extreme: rgb(0x242933),
        button: rgb(0x434C5E),
        button_hover: rgb(0x4C566A),
        card: rgb(0x343B49),
        border: rgb(0x434C5E),
        input: rgb(0x272C36),
        chip: rgb(0x3B4252),
        chip_hover: rgb(0x4C566A),
        placeholder: rgb(0x3B4252),
        text: rgb(0xECEFF4),
        text_dim: rgb(0xD8DEE9),
        text_muted: rgb(0xAEB6C6),
        accent: rgb(0x4A6890),
        error: rgb(0xF0A0A6),
        success: rgb(0xA3BE8C),
        link: rgb(0x88C0D0),
    },
    Palette {
        id: "dracula",
        name: "Dracula",
        light: false,
        bar: rgb(0x21222C),
        window: rgb(0x282A36),
        panel: rgb(0x282A36),
        extreme: rgb(0x1E1F29),
        button: rgb(0x44475A),
        button_hover: rgb(0x52566D),
        card: rgb(0x2F3140),
        border: rgb(0x44475A),
        input: rgb(0x21222C),
        chip: rgb(0x383A4A),
        chip_hover: rgb(0x44475A),
        placeholder: rgb(0x343746),
        text: rgb(0xF8F8F2),
        text_dim: rgb(0xC5C8D6),
        text_muted: rgb(0x9DA3C0),
        accent: rgb(0x6D4AA8),
        error: rgb(0xFF7B7B),
        success: rgb(0x50FA7B),
        link: rgb(0x8BE9FD),
    },
    Palette {
        id: "gruvbox",
        name: "Gruvbox",
        light: false,
        bar: rgb(0x1D2021),
        window: rgb(0x282828),
        panel: rgb(0x282828),
        extreme: rgb(0x1D2021),
        button: rgb(0x504945),
        button_hover: rgb(0x5C534E),
        card: rgb(0x32302F),
        border: rgb(0x504945),
        input: rgb(0x1D2021),
        chip: rgb(0x3C3836),
        chip_hover: rgb(0x504945),
        placeholder: rgb(0x3C3836),
        text: rgb(0xFBF1C7),
        text_dim: rgb(0xD5C4A1),
        text_muted: rgb(0xA89984),
        accent: rgb(0x9D3B08),
        error: rgb(0xFB7B6B),
        success: rgb(0xB8BB26),
        link: rgb(0x83A598),
    },
];

static ACTIVE: AtomicUsize = AtomicUsize::new(0);

/// Index of a theme id; unknown ids fall back to the default.
fn index_of(id: &str) -> usize {
    THEMES.iter().position(|t| t.id == id).unwrap_or(0)
}

/// The active palette.
pub fn p() -> &'static Palette {
    &THEMES[ACTIVE.load(Ordering::Relaxed)]
}

fn visuals(t: &Palette) -> egui::Visuals {
    let mut v = if t.light {
        egui::Visuals::light()
    } else {
        egui::Visuals::dark()
    };
    v.window_fill = t.window;
    v.panel_fill = t.panel;
    v.extreme_bg_color = t.extreme;
    v.faint_bg_color = t.card;
    v.hyperlink_color = t.link;
    v.error_fg_color = t.error;
    v.selection.bg_fill = t.accent;
    v.selection.stroke = Stroke::new(1.0_f32, t.text);
    v.window_stroke = Stroke::new(1.0_f32, t.border);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = t.card;
    w.noninteractive.bg_stroke = Stroke::new(1.0_f32, t.border);
    w.noninteractive.fg_stroke = Stroke::new(1.0_f32, t.text_dim);
    for (state, fill) in [
        (&mut w.inactive, t.button),
        (&mut w.hovered, t.button_hover),
        (&mut w.active, t.button_hover),
        (&mut w.open, t.button),
    ] {
        state.bg_fill = fill;
        state.weak_bg_fill = fill;
        state.fg_stroke = Stroke::new(1.0_f32, t.text);
    }
    for state in [
        &mut w.noninteractive,
        &mut w.inactive,
        &mut w.hovered,
        &mut w.active,
    ] {
        state.corner_radius = egui::CornerRadius::same(3);
    }
    v
}

/// Activate a theme by id (live; safe to call at any time).
pub fn apply(ctx: &egui::Context, id: &str) {
    let index = index_of(id);
    ACTIVE.store(index, Ordering::Relaxed);
    let t = &THEMES[index];
    // Pin egui's own dark/light preference so a desktop theme change
    // cannot swap in the other, uncustomised style.
    let base = if t.light {
        egui::Theme::Light
    } else {
        egui::Theme::Dark
    };
    ctx.set_theme(base);
    ctx.set_visuals_of(base, visuals(t));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contrast(a: Color32, b: Color32) -> f32 {
        let lum = |c: Color32| {
            let lin = |v: u8| {
                let v = f32::from(v) / 255.0;
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
        };
        let (x, y) = (lum(a) + 0.05, lum(b) + 0.05);
        x.max(y) / x.min(y)
    }

    #[test]
    fn ids_are_unique_and_unknown_ids_use_the_default() {
        for (i, t) in THEMES.iter().enumerate() {
            assert_eq!(index_of(t.id), i);
        }
        assert_eq!(index_of("no-such-theme"), 0);
    }

    #[test]
    fn every_theme_keeps_text_readable() {
        for t in &THEMES {
            for (fg, bg, min) in [
                (t.text, t.panel, 7.0),
                (t.text, t.card, 7.0),
                (t.text, t.chip, 4.5),
                (t.text, t.button, 4.5),
                (t.text, t.accent, 4.5),
                (t.text_dim, t.card, 4.5),
                (t.text_muted, t.panel, 4.5),
                (t.error, t.panel, 4.5),
                (t.link, t.card, 4.5),
            ] {
                let got = contrast(fg, bg);
                assert!(got >= min, "{}: {fg:?} on {bg:?} = {got:.2}", t.id);
            }
        }
    }
}
