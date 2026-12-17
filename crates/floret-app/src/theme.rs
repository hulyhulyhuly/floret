//! Floret's visual identity on top of the gpui-kit theme: note paper palettes
//! and light/dark synchronization.

use floret_core::config::ThemePreference;
use floret_core::model::NoteColor;
use gpui_kit::component::{ActiveTheme as _, Theme, ThemeMode};
use gpui_kit::{App, Hsla, WindowAppearance, rgb};

/// Colors of one note color in one appearance.
///
/// The palette is "floral stationery": warm, slightly desaturated paper tones
/// with an ink-like accent, so notes read like tinted notepaper rather than
/// saturated UI chips.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NotePalette {
    /// Paper background of a note surface (tile, quick note, preview card).
    pub surface_bg: Hsla,
    /// Slightly deeper band for headers and toolbars on that surface.
    pub header_bg: Hsla,
    pub border: Hsla,
    /// Saturated swatch used for color dots and pickers.
    pub dot: Hsla,
    /// Ink color for emphasis (icons, selected states) on the surface.
    pub accent: Hsla,
    /// Body text on the surface.
    pub foreground: Hsla,
}

const fn hex(value: u32) -> u32 {
    value
}

/// `[surface, header, border, dot, accent]` per color and appearance.
const fn palette_hex(color: NoteColor, dark: bool) -> [u32; 5] {
    match (color, dark) {
        // Buttercup paper.
        (NoteColor::Yellow, false) => [
            hex(0xFFF6D5),
            hex(0xFCEAA8),
            hex(0xF0D77A),
            hex(0xF2B705),
            hex(0xA86B12),
        ],
        (NoteColor::Yellow, true) => [
            hex(0x3A3322),
            hex(0x4A4027),
            hex(0x5E512F),
            hex(0xE8B931),
            hex(0xF6CF63),
        ],
        // Sage leaf.
        (NoteColor::Green, false) => [
            hex(0xEEF6E4),
            hex(0xDCEDC8),
            hex(0xC2DCA6),
            hex(0x7DB46C),
            hex(0x4F7F3A),
        ],
        (NoteColor::Green, true) => [
            hex(0x263123),
            hex(0x2F3D2B),
            hex(0x3F5139),
            hex(0x8CC47A),
            hex(0xA9D99A),
        ],
        // Forget-me-not.
        (NoteColor::Blue, false) => [
            hex(0xE8F1FB),
            hex(0xD3E4F7),
            hex(0xB4CFEE),
            hex(0x5B9BD5),
            hex(0x2F6DAE),
        ],
        (NoteColor::Blue, true) => [
            hex(0x212C38),
            hex(0x293747),
            hex(0x374A60),
            hex(0x6DAEE8),
            hex(0x9CC8F2),
        ],
        // Cherry blossom.
        (NoteColor::Pink, false) => [
            hex(0xFCEBF0),
            hex(0xF8D6E1),
            hex(0xF0B9CB),
            hex(0xE87DA0),
            hex(0xB4456B),
        ],
        (NoteColor::Pink, true) => [
            hex(0x3A2730),
            hex(0x4A2F3B),
            hex(0x5F3C4C),
            hex(0xEE8FB0),
            hex(0xF5B3CA),
        ],
        // Lavender.
        (NoteColor::Purple, false) => [
            hex(0xF1ECFA),
            hex(0xE2D8F5),
            hex(0xCDBDEC),
            hex(0x9B7FD4),
            hex(0x6A4CA8),
        ],
        (NoteColor::Purple, true) => [
            hex(0x2D2739),
            hex(0x382F48),
            hex(0x4A3E5F),
            hex(0xAE95E6),
            hex(0xCDB9F5),
        ],
        // Pebble linen.
        (NoteColor::Gray, false) => [
            hex(0xF3F1EE),
            hex(0xE6E2DC),
            hex(0xD3CDC4),
            hex(0x9C958B),
            hex(0x625C54),
        ],
        (NoteColor::Gray, true) => [
            hex(0x2A2826),
            hex(0x34312E),
            hex(0x45413C),
            hex(0xA8A198),
            hex(0xCFC8BE),
        ],
    }
}

/// Warm ink on light paper, warm parchment on dark paper.
const INK_LIGHT: u32 = 0x3B3326;
const INK_DARK: u32 = 0xEDE6DA;

/// The palette of `color` for a light (`dark == false`) or dark surface.
pub fn note_palette(color: NoteColor, dark: bool) -> NotePalette {
    let [surface, header, border, dot, accent] = palette_hex(color, dark);
    NotePalette {
        surface_bg: rgb(surface).into(),
        header_bg: rgb(header).into(),
        border: rgb(border).into(),
        dot: rgb(dot).into(),
        accent: rgb(accent).into(),
        foreground: rgb(if dark { INK_DARK } else { INK_LIGHT }).into(),
    }
}

/// [`note_palette`] for the active theme's appearance.
pub fn note_palette_for(color: NoteColor, cx: &App) -> NotePalette {
    note_palette(color, cx.theme().is_dark())
}

/// Floret's brand colors (the tray blossom's golden amber), for the title
/// badge and other identity marks.
pub fn blossom_petal() -> Hsla {
    rgb(0xF0961C).into()
}

pub fn blossom_heart() -> Hsla {
    rgb(0xFFF3C4).into()
}

/// The theme mode a preference resolves to under the given OS appearance.
pub fn resolve_mode(preference: ThemePreference, appearance: WindowAppearance) -> ThemeMode {
    match preference {
        ThemePreference::Light => ThemeMode::Light,
        ThemePreference::Dark => ThemeMode::Dark,
        ThemePreference::System => appearance.into(),
    }
}

/// Applies `preference` to the global gpui-kit theme.
///
/// With [`ThemePreference::System`] the mode follows `window_appearance`
/// (pass `window.appearance()` from an appearance observer, which is reliable
/// on Linux) or, without a window, the app-level appearance. Changing the
/// mode refreshes every window; an unchanged mode is a no-op.
pub fn sync_theme(
    preference: ThemePreference,
    window_appearance: Option<WindowAppearance>,
    cx: &mut App,
) {
    let appearance = window_appearance.unwrap_or_else(|| cx.window_appearance());
    let mode = resolve_mode(preference, appearance);
    if cx.theme().mode != mode {
        tracing::debug!(?preference, ?mode, "switching theme");
        Theme::change(mode, None, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_color_has_distinct_light_and_dark_palettes() {
        for color in NoteColor::ALL {
            let light = note_palette(color, false);
            let dark = note_palette(color, true);
            assert_ne!(light.surface_bg, dark.surface_bg, "{color:?}");
            assert!(
                light.surface_bg.l > dark.surface_bg.l,
                "{color:?}: light paper must be lighter"
            );
            assert!(
                light.foreground.l < light.surface_bg.l,
                "{color:?}: ink must be darker than light paper"
            );
            assert!(
                dark.foreground.l > dark.surface_bg.l,
                "{color:?}: ink must be lighter than dark paper"
            );
        }
    }

    #[test]
    fn color_dots_are_distinguishable() {
        for (i, a) in NoteColor::ALL.iter().enumerate() {
            for b in &NoteColor::ALL[i + 1..] {
                assert_ne!(
                    note_palette(*a, false).dot,
                    note_palette(*b, false).dot,
                    "{a:?} vs {b:?}"
                );
            }
        }
    }

    #[test]
    fn preference_resolution() {
        use WindowAppearance::*;
        assert_eq!(resolve_mode(ThemePreference::Light, Dark), ThemeMode::Light);
        assert_eq!(resolve_mode(ThemePreference::Dark, Light), ThemeMode::Dark);
        assert_eq!(resolve_mode(ThemePreference::System, Dark), ThemeMode::Dark);
        assert_eq!(
            resolve_mode(ThemePreference::System, VibrantDark),
            ThemeMode::Dark
        );
        assert_eq!(
            resolve_mode(ThemePreference::System, VibrantLight),
            ThemeMode::Light
        );
    }
}
