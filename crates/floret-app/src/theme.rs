//! Floret's visual identity on top of the gpui-kit theme: color themes (see
//! [`color_theme`]), note paper (see [`paper`]), light/dark synchronization, and
//! the user's UI scale and font choices.
//!
//! # How the UI scale works
//!
//! gpui-component's `Root` sets every window's rem size to the theme's
//! `font_size` on each frame, and GPUI's Tailwind-style helpers (`.p_2()`,
//! `.text_sm()`, `.size_4()`…) as well as the components' own sizes are rem
//! based. Scaling the theme metrics ([`ThemeMetrics`]) therefore scales the
//! whole interface; the few lengths Floret writes itself go through
//! [`ui_rems`] so they follow the same rem.

mod color_theme;
mod paper;

use floret_core::config::{AppConfig, ColorTheme, ThemePreference, sanitize_ui_scale};
use gpui_kit::component::{ActiveTheme as _, Theme, ThemeConfig, ThemeMode, TypographyTokens};
use gpui_kit::{App, Global, Hsla, Pixels, Rems, SharedString, WindowAppearance, px, rems};

pub use color_theme::add_fonts;
pub use paper::{NotePalette, color_code, note_palette, note_palette_for, stationery};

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

/// Applies the configured theme to the global gpui-kit theme: the color theme,
/// its light or dark side, the matching application icons and papers, then the
/// UI scale and fonts ([`apply_appearance`]).
///
/// With [`ThemePreference::System`] the mode follows `window_appearance`
/// (pass `window.appearance()` from an appearance observer, which is reliable
/// on Linux) or, without a window, the app-level appearance. Changing the
/// mode reloads the registered light or dark theme file, which may carry its
/// own radii and families, so the scale and fonts are always applied again
/// afterwards. Anything already in place is left alone, so calling this with an
/// unchanged config refreshes nothing.
pub fn sync_theme(config: &AppConfig, window_appearance: Option<WindowAppearance>, cx: &mut App) {
    let appearance = window_appearance.unwrap_or_else(|| cx.window_appearance());
    let mode = resolve_mode(config.theme, appearance);
    let other_theme = stationery(cx).theme != config.color_theme;
    if other_theme {
        color_theme::register(config.color_theme, cx);
    }
    if other_theme || cx.theme().mode != mode {
        tracing::debug!(theme = ?config.color_theme, preference = ?config.theme, ?mode, "switching theme");
        Theme::change(mode, None, cx);
    }
    crate::platform_runtime::sync_appearance_icons(mode == ThemeMode::Dark, cx);
    paper::apply_stationery(config, cx);
    apply_appearance(config, cx);
}

/// The theme file that the colors on screen come from.
pub fn theme_file(cx: &App) -> &ThemeConfig {
    let theme = cx.theme();
    if theme.is_dark() {
        &theme.dark_theme
    } else {
        &theme.light_theme
    }
}

/// Less important text in a sidebar. `muted_foreground` is made for the
/// background of windows; that of a sidebar may be too close to it.
pub fn sidebar_muted(theme: &Theme) -> Hsla {
    theme.sidebar_foreground.opacity(0.7)
}

/// The line beside a quote, if the color theme has one of its own.
pub fn quote_line(cx: &App) -> Option<Hsla> {
    match stationery(cx).theme {
        ColorTheme::Floret => None,
        // Taaffeite.
        ColorTheme::KohakuGems => Some(cx.theme().magenta_light),
    }
}

// ----- UI scale --------------------------------------------------------------

/// gpui-component's default theme metrics, the 100 % layout. `font_size`
/// doubles as the rem size of every window. Theme files may only change the
/// radii: what fits where is worked out for these sizes of text.
const BASE_REM: f32 = 16.;
const BASE_MONO_FONT_SIZE: f32 = 13.;
const BASE_RADIUS: f32 = 6.;
const BASE_RADIUS_LG: f32 = 8.;

/// The sizes of a theme file for one UI scale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThemeMetrics {
    /// UI text size, and the rem size of every window.
    pub font_size: Pixels,
    pub mono_font_size: Pixels,
    pub radius: Pixels,
    pub radius_lg: Pixels,
}

impl ThemeMetrics {
    /// The metrics of `file` at `scale` (sanitized, so a hand-edited value
    /// cannot produce a zero or negative rem).
    pub fn scaled(file: &ThemeConfig, scale: f32) -> Self {
        let scale = sanitize_ui_scale(scale);
        let radius = |of_file: Option<usize>, base: f32| {
            px(of_file.map_or(base, |radius| radius as f32) * scale)
        };
        Self {
            font_size: px(BASE_REM * scale),
            mono_font_size: px(BASE_MONO_FONT_SIZE * scale),
            radius: radius(file.radius, BASE_RADIUS),
            radius_lg: radius(file.radius_lg, BASE_RADIUS_LG),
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

/// Whether the theme currently carries a family that the user chose or the
/// theme file names, per slot. Once neither does, the slot goes back to the
/// platform default; without a named family it keeps whatever gpui-component
/// resolved the default to, so re-applying never undoes that resolution.
#[derive(Debug, Clone, Copy, Default)]
struct AppliedFonts {
    ui_named: bool,
    editor_named: bool,
}

impl Global for AppliedFonts {}

/// The family to put in one theme slot, or `None` to leave it alone.
///
/// - The family that the user `configured`, or else that `of_theme`, replaces
///   anything else.
/// - With neither, `system_default` is restored only if there has been one
///   (`named`); otherwise the default already in the slot stays.
fn family_update(
    configured: Option<&str>,
    of_theme: Option<&str>,
    current: &str,
    named: bool,
    system_default: impl FnOnce() -> SharedString,
) -> Option<SharedString> {
    match configured.or(of_theme) {
        Some(family) => (family != current).then(|| SharedString::from(family.to_owned())),
        None => named.then(system_default),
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
    let file = theme_file(cx);
    let metrics = ThemeMetrics::scaled(file, config.ui_scale);
    let applied = cx.try_global::<AppliedFonts>().copied().unwrap_or_default();
    let named = AppliedFonts {
        ui_named: config.ui_font_family.is_some() || file.font_family.is_some(),
        editor_named: config.editor_font_family.is_some() || file.mono_font_family.is_some(),
    };
    let theme = cx.theme();
    let ui_family = family_update(
        config.ui_font_family.as_deref(),
        file.font_family.as_deref(),
        &theme.font_family,
        applied.ui_named,
        || SYSTEM_UI_FONT.into(),
    );
    let mono_family = family_update(
        config.editor_font_family.as_deref(),
        file.mono_font_family.as_deref(),
        &theme.mono_font_family,
        applied.editor_named,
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
    cx.set_global(named);
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// Those of a theme file that says nothing about sizes.
    fn metrics(scale: f32) -> ThemeMetrics {
        ThemeMetrics::scaled(&ThemeConfig::default(), scale)
    }

    #[test]
    fn default_scale_keeps_gpui_component_metrics() {
        let metrics = metrics(1.0);
        assert_eq!(metrics.font_size, px(16.));
        assert_eq!(metrics.mono_font_size, px(13.));
        assert_eq!(metrics.radius, px(6.));
        assert_eq!(metrics.radius_lg, px(8.));
    }

    #[test]
    fn metrics_scale_linearly_and_sanitize_the_scale() {
        let larger = metrics(1.5);
        assert_eq!(larger.font_size, px(24.));
        assert_eq!(larger.mono_font_size, px(19.5));
        assert_eq!(larger.radius, px(9.));
        assert_eq!(larger.radius_lg, px(12.));

        // Out-of-range and non-finite scales never reach the theme.
        assert_eq!(metrics(10.), metrics(2.0));
        assert_eq!(metrics(0.1), metrics(0.75));
        assert_eq!(metrics(f32::NAN), metrics(1.0));
    }

    #[test]
    fn a_theme_file_can_round_the_corners_more() {
        let mut file = ThemeConfig::default();
        file.radius = Some(8);
        file.radius_lg = Some(12);
        let round = ThemeMetrics::scaled(&file, 1.5);
        assert_eq!((round.radius, round.radius_lg), (px(12.), px(18.)));
        assert_eq!(round.font_size, metrics(1.5).font_size);
    }

    #[test]
    fn ui_rems_measure_their_pixels_at_every_scale() {
        for scale in [0.75, 1.0, 1.25, 2.0] {
            let rem = metrics(scale).font_size;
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
            family_update(Some("Inter"), None, ".SystemUIFont", false, default_family),
            Some("Inter".into())
        );
        assert_eq!(
            family_update(Some("Inter"), None, "Lato", true, default_family),
            Some("Inter".into())
        );
        // Already in place: nothing to do.
        assert_eq!(
            family_update(Some("Inter"), None, "Inter", true, default_family),
            None
        );
    }

    #[test]
    fn the_family_of_the_theme_is_there_unless_another_is_configured() {
        assert_eq!(
            family_update(None, Some("Inter"), ".SystemUIFont", false, default_family),
            Some("Inter".into())
        );
        // Loading the theme file has put its family in place of the user's.
        assert_eq!(
            family_update(Some("Lato"), Some("Inter"), "Inter", true, default_family),
            Some("Lato".into())
        );
        assert_eq!(
            family_update(None, Some("Inter"), "Inter", true, default_family),
            None
        );
    }

    #[test]
    fn going_back_to_default_replaces_only_a_named_family() {
        // The user cleared their choice, or the theme changed to one without
        // a font of its own: hand the slot back to the default.
        assert_eq!(
            family_update(None, None, "Inter", true, default_family),
            Some("System".into())
        );
        // None was ever named: keep what gpui-component resolved the default to.
        assert_eq!(
            family_update(None, None, "Ubuntu Sans", false, default_family),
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
