//! Floret's visual identity on top of the gpui-kit theme: note paper palettes,
//! light/dark synchronization, and the user's UI scale and font choices.
//!
//! # How the UI scale works
//!
//! gpui-component's `Root` sets every window's rem size to the theme's
//! `font_size` on each frame, and GPUI's Tailwind-style helpers (`.p_2()`,
//! `.text_sm()`, `.size_4()`…) as well as the components' own sizes are rem
//! based. Scaling the theme metrics ([`ThemeMetrics`]) therefore scales the
//! whole interface; the few lengths Floret writes itself go through
//! [`ui_rems`] so they follow the same rem.

use floret_core::config::{AppConfig, ThemePreference, sanitize_ui_scale};
use floret_core::model::NoteColor;
use gpui_kit::component::{ActiveTheme as _, Theme, ThemeMode, TypographyTokens};
use gpui_kit::{App, Global, Hsla, Pixels, Rems, SharedString, WindowAppearance, px, rems, rgb};

/// Colors of one note color in one appearance.
///
/// The palette is "floral stationery": warm, slightly desaturated paper tones
/// with an ink-like accent, so notes read like tinted notepaper rather than
/// saturated UI chips.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NotePalette {
    /// Paper background of a note surface (tile, quick note, preview card).
    pub surface_bg: Hsla,
    /// Slightly deeper band for the headers on that surface, and what opens
    /// from them.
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

/// Embedded brand app-icon path (full rounded-square tile) for the active theme.
pub fn brand_icon_path(is_dark: bool) -> &'static str {
    if is_dark {
        crate::assets::BRAND_ICON_DARK_PATH
    } else {
        crate::assets::BRAND_ICON_LIGHT_PATH
    }
}

/// Embedded transparent Lily of the Valley mark path for compact UI badges.
pub fn brand_mark_path(is_dark: bool) -> &'static str {
    if is_dark {
        crate::assets::BRAND_MARK_DARK_PATH
    } else {
        crate::assets::BRAND_MARK_LIGHT_PATH
    }
}

/// The theme mode a preference resolves to under the given OS appearance.
pub fn resolve_mode(preference: ThemePreference, appearance: WindowAppearance) -> ThemeMode {
    match preference {
        ThemePreference::Light => ThemeMode::Light,
        ThemePreference::Dark => ThemeMode::Dark,
        ThemePreference::System => appearance.into(),
    }
}

/// Applies the configured theme to the global gpui-kit theme: the light or
/// dark mode, the matching application icons, then the UI scale and fonts
/// ([`apply_appearance`]).
///
/// With [`ThemePreference::System`] the mode follows `window_appearance`
/// (pass `window.appearance()` from an appearance observer, which is reliable
/// on Linux) or, without a window, the app-level appearance. Changing the
/// mode reloads the registered light or dark theme, which may carry its own
/// font sizes, radii and families, so the scale and fonts are always applied
/// again afterwards. Anything already in place is left alone, so calling
/// this with an unchanged config refreshes nothing.
pub fn sync_theme(config: &AppConfig, window_appearance: Option<WindowAppearance>, cx: &mut App) {
    let appearance = window_appearance.unwrap_or_else(|| cx.window_appearance());
    let mode = resolve_mode(config.theme, appearance);
    if cx.theme().mode != mode {
        tracing::debug!(preference = ?config.theme, ?mode, "switching theme");
        Theme::change(mode, None, cx);
    }
    crate::platform_runtime::sync_appearance_icons(mode == ThemeMode::Dark, cx);
    apply_appearance(config, cx);
}

// ----- UI scale --------------------------------------------------------------

/// gpui-component's default theme metrics, the 100 % layout. `font_size`
/// doubles as the rem size of every window.
const BASE_REM: f32 = 16.;
const BASE_MONO_FONT_SIZE: f32 = 13.;
const BASE_RADIUS: f32 = 6.;
const BASE_RADIUS_LG: f32 = 8.;

/// The theme sizes for one UI scale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThemeMetrics {
    /// UI text size, and the rem size of every window.
    pub font_size: Pixels,
    pub mono_font_size: Pixels,
    pub radius: Pixels,
    pub radius_lg: Pixels,
}

impl ThemeMetrics {
    /// The metrics at `scale` (sanitized, so a hand-edited value cannot
    /// produce a zero or negative rem).
    pub fn scaled(scale: f32) -> Self {
        let scale = sanitize_ui_scale(scale);
        Self {
            font_size: px(BASE_REM * scale),
            mono_font_size: px(BASE_MONO_FONT_SIZE * scale),
            radius: px(BASE_RADIUS * scale),
            radius_lg: px(BASE_RADIUS_LG * scale),
        }
    }

    fn of(theme: &Theme) -> Self {
        Self {
            font_size: theme.font_size,
            mono_font_size: theme.mono_font_size,
            radius: theme.radius,
            radius_lg: theme.radius_lg,
        }
    }

    fn apply_to(self, theme: &mut Theme) {
        theme.font_size = self.font_size;
        theme.mono_font_size = self.mono_font_size;
        theme.radius = self.radius;
        theme.radius_lg = self.radius_lg;
    }
}

/// A length that measures `px_at_100` pixels at 100 % UI scale and grows
/// with the scale: it is expressed in rems, which follow the theme's font
/// size. Use it for every fixed size Floret writes (dots, badges, widths),
/// so nothing stays small next to scaled text.
pub fn ui_rems(px_at_100: f32) -> Rems {
    rems(px_at_100 / BASE_REM)
}

/// `px_at_100` at `scale`, in pixels: for the few sizes needed outside a
/// window's layout, such as the bounds a window is opened with.
pub fn scaled_px(px_at_100: f32, scale: f32) -> Pixels {
    px(px_at_100 * sanitize_ui_scale(scale))
}

/// The UI scale in use, or 100 % before the app state exists.
pub fn current_ui_scale(cx: &App) -> f32 {
    crate::state::FloretAppGlobal::try_state(cx)
        .map_or(floret_core::config::DEFAULT_UI_SCALE, |state| {
            state.read(cx).config().ui_scale
        })
}

/// The size note text is shown at (editor, preview, tiles): the configured
/// font size, zoomed by the UI scale like the rest of the interface.
/// Markdown headings follow it, because the text views keep gpui-component's
/// default heading sizes, which are relative to the body text.
pub fn note_text_size(config: &AppConfig) -> Pixels {
    px(f32::from(config.font_size) * sanitize_ui_scale(config.ui_scale))
}

// ----- Fonts -----------------------------------------------------------------

/// The virtual family GPUI maps to the platform's UI font. gpui-component
/// replaces it with the installed family it resolves to where that differs
/// (Linux), whenever the theme's fonts change.
const SYSTEM_UI_FONT: &str = ".SystemUIFont";

/// The platform's default monospace family (Menlo, Consolas, DejaVu Sans
/// Mono). gpui-component swaps it for an installed alternative when it is
/// missing, whenever the theme's fonts change.
fn system_mono_font() -> SharedString {
    TypographyTokens::default().mono
}

/// Whether the theme currently carries a family the user chose, per slot.
/// Going back to "System Default" then hands the slot back to the platform
/// default; without a custom family the slot keeps whatever gpui-component
/// resolved the default to, so re-applying never undoes that resolution.
#[derive(Debug, Clone, Copy, Default)]
struct AppliedFonts {
    ui_custom: bool,
    editor_custom: bool,
}

impl Global for AppliedFonts {}

/// The family to put in one theme slot, or `None` to leave it alone.
///
/// - A configured family replaces anything else (including a family a light
///   or dark theme file brought along).
/// - No configured family restores `system_default` only if a custom family
///   is in the slot; otherwise the default already there stays.
fn family_update(
    configured: Option<&str>,
    current: &str,
    custom_applied: bool,
    system_default: impl FnOnce() -> SharedString,
) -> Option<SharedString> {
    match configured {
        Some(family) => (family != current).then(|| SharedString::from(family.to_owned())),
        None => custom_applied.then(system_default),
    }
}

/// Applies the UI scale and font families of `config` to the global theme.
/// Idempotent: the theme (and every window) is only touched when something
/// differs.
///
/// `ui_font_family` sets the theme's UI family, which also renders Markdown
/// prose; `editor_font_family` sets its monospace family, used by the note
/// editor and by Markdown code. A family that is not installed is passed on
/// as is: GPUI draws it with its fallback font stack.
pub fn apply_appearance(config: &AppConfig, cx: &mut App) {
    let metrics = ThemeMetrics::scaled(config.ui_scale);
    let applied = cx.try_global::<AppliedFonts>().copied().unwrap_or_default();
    let theme = cx.theme();
    let ui_family = family_update(
        config.ui_font_family.as_deref(),
        &theme.font_family,
        applied.ui_custom,
        || SYSTEM_UI_FONT.into(),
    );
    let mono_family = family_update(
        config.editor_font_family.as_deref(),
        &theme.mono_font_family,
        applied.editor_custom,
        system_mono_font,
    );
    let metrics_changed = ThemeMetrics::of(theme) != metrics;

    if metrics_changed || ui_family.is_some() || mono_family.is_some() {
        tracing::debug!(
            scale = config.ui_scale,
            ?ui_family,
            ?mono_family,
            "applying UI scale and fonts"
        );
        // `Theme::update` re-resolves default families when a family
        // changes, rebuilds the Base projection and the text view defaults
        // (code blocks read the monospace family from there) and refreshes
        // every window.
        Theme::update(cx, |theme| {
            metrics.apply_to(theme);
            if let Some(family) = ui_family {
                theme.font_family = family;
            }
            if let Some(family) = mono_family {
                theme.mono_font_family = family;
            }
        });
    }
    cx.set_global(AppliedFonts {
        ui_custom: config.ui_font_family.is_some(),
        editor_custom: config.editor_font_family.is_some(),
    });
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

    #[test]
    fn default_scale_keeps_gpui_component_metrics() {
        let metrics = ThemeMetrics::scaled(1.0);
        assert_eq!(metrics.font_size, px(16.));
        assert_eq!(metrics.mono_font_size, px(13.));
        assert_eq!(metrics.radius, px(6.));
        assert_eq!(metrics.radius_lg, px(8.));
    }

    #[test]
    fn metrics_scale_linearly_and_sanitize_the_scale() {
        let metrics = ThemeMetrics::scaled(1.5);
        assert_eq!(metrics.font_size, px(24.));
        assert_eq!(metrics.mono_font_size, px(19.5));
        assert_eq!(metrics.radius, px(9.));
        assert_eq!(metrics.radius_lg, px(12.));

        // Out-of-range and non-finite scales never reach the theme.
        assert_eq!(ThemeMetrics::scaled(10.), ThemeMetrics::scaled(2.0));
        assert_eq!(ThemeMetrics::scaled(0.1), ThemeMetrics::scaled(0.75));
        assert_eq!(ThemeMetrics::scaled(f32::NAN), ThemeMetrics::scaled(1.0));
    }

    #[test]
    fn ui_rems_measure_their_pixels_at_every_scale() {
        for scale in [0.75, 1.0, 1.25, 2.0] {
            let rem = ThemeMetrics::scaled(scale).font_size;
            assert_eq!(ui_rems(16.).to_pixels(rem), rem);
            assert_eq!(ui_rems(34.).to_pixels(rem), scaled_px(34., scale));
        }
    }

    #[test]
    fn note_text_follows_font_size_and_ui_scale() {
        let mut config = AppConfig {
            font_size: 15,
            ..AppConfig::default()
        };
        assert_eq!(note_text_size(&config), px(15.));
        config.ui_scale = 1.2;
        assert_eq!(note_text_size(&config), px(18.));
        config.ui_scale = f32::INFINITY;
        assert_eq!(note_text_size(&config), px(15.));
    }

    fn default_family() -> SharedString {
        "System".into()
    }

    #[test]
    fn configured_family_replaces_anything_else() {
        assert_eq!(
            family_update(Some("Inter"), ".SystemUIFont", false, default_family),
            Some("Inter".into())
        );
        assert_eq!(
            family_update(Some("Inter"), "Lato", true, default_family),
            Some("Inter".into())
        );
        // Already in place: nothing to do.
        assert_eq!(
            family_update(Some("Inter"), "Inter", true, default_family),
            None
        );
    }

    #[test]
    fn going_back_to_default_restores_only_a_custom_family() {
        // The user cleared their choice: hand the slot back to the default.
        assert_eq!(
            family_update(None, "Inter", true, default_family),
            Some("System".into())
        );
        // No custom family was ever applied: keep what the theme (or
        // gpui-component's default-font resolution) put there.
        assert_eq!(
            family_update(None, "Ubuntu Sans", false, default_family),
            None
        );
    }

    #[test]
    fn default_families_are_the_ones_gpui_component_resolves() {
        let tokens = TypographyTokens::default();
        assert_eq!(SYSTEM_UI_FONT, tokens.sans.as_ref());
        assert_eq!(system_mono_font(), tokens.mono);
    }
}
