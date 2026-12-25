//! Colour themes. Every UI colour comes from the active [`Palette`];
//! only overlays drawn on top of video or thumbnails (scrims, badges,
//! the brand mark) stay fixed.

use eframe::egui::{self, Color32, Stroke};
use serde::{Deserialize, Serialize};
use std::sync::{PoisonError, RwLock};

#[derive(Clone, Copy)]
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
pub static THEMES: [Palette; 9] = [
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
    Palette {
        id: "monokai",
        name: "Monokai",
        light: false,
        bar: rgb(0x1E1F1C),
        window: rgb(0x272822),
        panel: rgb(0x272822),
        extreme: rgb(0x1E1F1C),
        button: rgb(0x49483E),
        button_hover: rgb(0x57564A),
        card: rgb(0x2D2E27),
        border: rgb(0x49483E),
        input: rgb(0x1E1F1C),
        chip: rgb(0x3E3D32),
        chip_hover: rgb(0x49483E),
        placeholder: rgb(0x34352E),
        text: rgb(0xF8F8F2),
        text_dim: rgb(0xCFCFC2),
        text_muted: rgb(0xA6A28C),
        accent: rgb(0x9E1F52),
        error: rgb(0xFF7A93),
        success: rgb(0xA6E22E),
        link: rgb(0x66D9EF),
    },
    Palette {
        id: "catppuccin",
        name: "Catppuccin",
        light: false,
        bar: rgb(0x181825),
        window: rgb(0x1E1E2E),
        panel: rgb(0x1E1E2E),
        extreme: rgb(0x11111B),
        button: rgb(0x45475A),
        button_hover: rgb(0x585B70),
        card: rgb(0x262637),
        border: rgb(0x45475A),
        input: rgb(0x181825),
        chip: rgb(0x313244),
        chip_hover: rgb(0x45475A),
        placeholder: rgb(0x2A2A3C),
        text: rgb(0xCDD6F4),
        text_dim: rgb(0xBAC2DE),
        text_muted: rgb(0x9399B2),
        accent: rgb(0x66479C),
        error: rgb(0xF38BA8),
        success: rgb(0xA6E3A1),
        link: rgb(0x89B4FA),
    },
    Palette {
        id: "vscode",
        name: "VS Code",
        light: false,
        bar: rgb(0x333333),
        window: rgb(0x1E1E1E),
        panel: rgb(0x1E1E1E),
        extreme: rgb(0x181818),
        button: rgb(0x3C3C3C),
        button_hover: rgb(0x4A4A4A),
        card: rgb(0x252526),
        border: rgb(0x3C3C3C),
        input: rgb(0x313131),
        chip: rgb(0x2D2D2D),
        chip_hover: rgb(0x3C3C3C),
        placeholder: rgb(0x2A2A2A),
        text: rgb(0xE4E4E4),
        text_dim: rgb(0xBBBBBB),
        text_muted: rgb(0x969696),
        accent: rgb(0x0A5A8F),
        error: rgb(0xF48771),
        success: rgb(0x89D185),
        link: rgb(0x4FA6FF),
    },
];

/// Stored theme id of the user's own colours.
pub const CUSTOM_ID: &str = "custom";

/// The colours the user picks; every other shade is derived from them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomColors {
    pub background: [u8; 3],
    pub surface: [u8; 3],
    pub text: [u8; 3],
    pub accent: [u8; 3],
    pub link: [u8; 3],
}

impl Default for CustomColors {
    fn default() -> Self {
        Self::from_palette(&THEMES[0])
    }
}

impl CustomColors {
    /// Start editing from an existing theme.
    pub fn from_palette(t: &Palette) -> Self {
        let parts = |c: Color32| [c.r(), c.g(), c.b()];
        Self {
            background: parts(t.panel),
            surface: parts(t.card),
            text: parts(t.text),
            accent: parts(t.accent),
            link: parts(t.link),
        }
    }

    pub fn palette(&self) -> Palette {
        let color = |[r, g, b]: [u8; 3]| Color32::from_rgb(r, g, b);
        let (bg, surface, text) = (
            color(self.background),
            color(self.surface),
            color(self.text),
        );
        let light = luminance(bg) > 0.35;
        let toward_text = |amount| mix(surface, text, amount);
        let extreme = if light {
            mix(bg, text, 0.07)
        } else {
            mix(bg, Color32::BLACK, 0.3)
        };
        Palette {
            id: CUSTOM_ID,
            name: "Custom",
            light,
            bar: mix(bg, surface, 0.5),
            window: bg,
            panel: bg,
            extreme,
            button: toward_text(0.13),
            button_hover: toward_text(0.21),
            card: surface,
            border: toward_text(0.18),
            input: extreme,
            chip: toward_text(0.07),
            chip_hover: toward_text(0.19),
            placeholder: toward_text(0.05),
            text,
            text_dim: mix(text, bg, 0.2),
            text_muted: mix(text, bg, 0.32),
            accent: color(self.accent),
            error: rgb(if light { 0xB3261E } else { 0xFF786E }),
            success: rgb(if light { 0x1B6E43 } else { 0x64BE87 }),
            link: color(self.link),
        }
    }

    /// Whether some text would be hard to read with these colours.
    pub fn hard_to_read(&self) -> bool {
        let t = self.palette();
        [t.panel, t.card, t.accent]
            .iter()
            .any(|bg| contrast(t.text, *bg) < 4.5)
            || contrast(t.link, t.card) < 3.0
    }
}

fn mix(a: Color32, b: Color32, amount: f32) -> Color32 {
    let blend = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * amount) as u8;
    Color32::from_rgb(
        blend(a.r(), b.r()),
        blend(a.g(), b.g()),
        blend(a.b(), b.b()),
    )
}

fn luminance(c: Color32) -> f32 {
    let linear = |v: u8| {
        let v = f32::from(v) / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(c.r()) + 0.7152 * linear(c.g()) + 0.0722 * linear(c.b())
}

fn contrast(a: Color32, b: Color32) -> f32 {
    let (x, y) = (luminance(a) + 0.05, luminance(b) + 0.05);
    x.max(y) / x.min(y)
}

static ACTIVE: RwLock<Palette> = RwLock::new(THEMES[0]);

/// The palette for a theme id; unknown ids fall back to the default.
fn palette_for(id: &str, custom: &CustomColors) -> Palette {
    if id == CUSTOM_ID {
        return custom.palette();
    }
    *THEMES.iter().find(|t| t.id == id).unwrap_or(&THEMES[0])
}

/// The active palette.
pub fn p() -> Palette {
    *ACTIVE.read().unwrap_or_else(PoisonError::into_inner)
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
pub fn apply(ctx: &egui::Context, id: &str, custom: &CustomColors) {
    let t = palette_for(id, custom);
    *ACTIVE.write().unwrap_or_else(PoisonError::into_inner) = t;
    // Pin egui's own dark/light preference so a desktop theme change
    // cannot swap in the other, uncustomised style.
    let base = if t.light {
        egui::Theme::Light
    } else {
        egui::Theme::Dark
    };
    ctx.set_theme(base);
    ctx.set_visuals_of(base, visuals(&t));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_unknown_ids_use_the_default() {
        for (i, t) in THEMES.iter().enumerate() {
            assert_eq!(THEMES.iter().position(|o| o.id == t.id), Some(i));
        }
        let custom = CustomColors::default();
        assert_eq!(palette_for("no-such-theme", &custom).id, "dark");
        assert_eq!(palette_for(CUSTOM_ID, &custom).id, CUSTOM_ID);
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

    #[test]
    fn custom_colors_from_any_theme_are_readable() {
        for t in &THEMES {
            assert!(!CustomColors::from_palette(t).hard_to_read(), "{}", t.id);
        }
        let mut bad = CustomColors::default();
        bad.text = bad.background;
        assert!(bad.hard_to_read());
    }
}
