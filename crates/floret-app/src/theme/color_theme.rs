//! What the windows look like in a [`ColorTheme`]: the theme files of
//! gpui-component and the fonts they name. The papers of notes are in
//! [`super::paper`].

use std::borrow::Cow;
use std::rc::Rc;

use floret_core::config::ColorTheme;
use gpui_kit::App;
use gpui_kit::component::{Theme, ThemeConfig, ThemeRegistry};

const KOHAKU_GEMS: &str = include_str!("../../../../assets/themes/kohaku-gems.json");

const FONTS: [&[u8]; 8] = [
    include_bytes!("../../../../assets/fonts/inter/Inter-Regular.ttf"),
    include_bytes!("../../../../assets/fonts/inter/Inter-Italic.ttf"),
    include_bytes!("../../../../assets/fonts/inter/Inter-Medium.ttf"),
    include_bytes!("../../../../assets/fonts/inter/Inter-SemiBold.ttf"),
    include_bytes!("../../../../assets/fonts/inter/Inter-Bold.ttf"),
    include_bytes!("../../../../assets/fonts/jetbrains-mono/JetBrainsMono-Regular.ttf"),
    include_bytes!("../../../../assets/fonts/jetbrains-mono/JetBrainsMono-Italic.ttf"),
    include_bytes!("../../../../assets/fonts/jetbrains-mono/JetBrainsMono-Bold.ttf"),
];

/// Makes the fonts that theme files name available. That is done in every theme,
/// because the settings offer them like the fonts of the system.
pub fn add_fonts(cx: &App) {
    let fonts = FONTS.map(Cow::Borrowed).to_vec();
    if let Err(error) = cx.text_system().add_fonts(fonts) {
        tracing::warn!("could not add the fonts of the themes: {error:#}");
    }
}

/// Registers the light and the dark side of `color_theme`. What is on screen
/// stays until [`Theme::change`] loads one of them.
pub(super) fn register(color_theme: ColorTheme, cx: &mut App) {
    let [light, dark] = match color_theme {
        ColorTheme::Floret => {
            let registry = ThemeRegistry::global(cx);
            [
                registry.default_light_theme().clone(),
                registry.default_dark_theme().clone(),
            ]
        }
        ColorTheme::KohakuGems => sides(KOHAKU_GEMS),
    };
    let theme = Theme::global_mut(cx);
    theme.light_theme = light;
    theme.dark_theme = dark;
}

/// The light and the dark side in a theme file of Floret.
fn sides(file: &str) -> [Rc<ThemeConfig>; 2] {
    // Not the global one: after a change to that, the theme on screen is loaded
    // once more, without the user's scale and fonts.
    let mut registry = ThemeRegistry::default();
    registry
        .load_themes_from_str(file)
        .expect("the tests read this file");
    // Light comes first.
    let sides: Vec<_> = registry.sorted_themes().into_iter().cloned().collect();
    sides.try_into().expect("the file has two sides")
}

#[cfg(test)]
mod tests {
    use floret_core::config::ThemePreference;
    use floret_core::model::{NoteColor, Rgb};
    use gpui_kit::component::ActiveTheme as _;
    use gpui_kit::{Hsla, Rgba, TestAppContext, px};
    use serde_json::Value;

    use super::*;
    use crate::test_app::TestApp;
    use crate::theme::paper::contrast;
    use crate::theme::{note_palette_for, sidebar_muted};

    fn show(app: &TestApp, theme: ColorTheme, mode: ThemePreference, cx: &mut TestAppContext) {
        let saved = app.state.update(cx, |state, cx| {
            state.change_config(
                |config| {
                    config.color_theme = theme;
                    config.theme = mode;
                },
                cx,
            )
        });
        assert!(saved);
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn a_theme_leaves_nothing_behind(cx: &mut TestAppContext) {
        let app = TestApp::start(&[], cx);
        app.zoom(1.5, cx);
        let look = |cx: &mut TestAppContext| {
            cx.read(|cx| {
                let theme = cx.theme();
                (
                    theme.colors,
                    [theme.radius, theme.radius_lg],
                    [theme.font_family.clone(), theme.mono_font_family.clone()],
                    theme.highlight_theme.name.clone(),
                    note_palette_for(NoteColor::Yellow, cx),
                )
            })
        };
        for mode in [ThemePreference::Light, ThemePreference::Dark] {
            show(&app, ColorTheme::Floret, mode, cx);
            let before = look(cx);

            show(&app, ColorTheme::KohakuGems, mode, cx);
            let gems = look(cx);
            assert!(gems.0 != before.0);
            assert_eq!(gems.1, [px(12.), px(18.)], "scaled");
            assert_eq!(gems.2, ["Inter", "JetBrains Mono"]);
            assert_ne!(gems.4, before.4);

            show(&app, ColorTheme::Floret, mode, cx);
            assert!(look(cx) == before, "{mode:?}");
        }
    }

    #[gpui_kit::test]
    fn a_font_the_user_chose_stays_in_every_theme(cx: &mut TestAppContext) {
        let app = TestApp::start(&[], cx);
        let choose = |font: Option<&str>, cx: &mut TestAppContext| {
            let font = font.map(str::to_owned);
            app.state.update(cx, |state, cx| {
                state.change_config(|config| config.ui_font_family = font, cx)
            });
            cx.read(|cx| cx.theme().font_family.clone())
        };
        assert_eq!(choose(Some("Lato"), cx), "Lato");
        for mode in [ThemePreference::Dark, ThemePreference::Light] {
            show(&app, ColorTheme::KohakuGems, mode, cx);
            assert_eq!(cx.read(|cx| cx.theme().font_family.clone()), "Lato");
        }
        assert_eq!(choose(None, cx), "Inter");
    }

    /// The contrast of `text` to the `ground` it is on, which is on `window`.
    fn legibility(text: Hsla, ground: Hsla, window: Hsla) -> f32 {
        let opaque = |color: Hsla| {
            let Rgba { r, g, b, .. } = color.into();
            let [red, green, blue] = [r, g, b].map(|channel| (channel * 255.).round() as u8);
            Rgb { red, green, blue }
        };
        let ground = window.blend(ground);
        contrast(opaque(ground.blend(text)), opaque(ground))
    }

    #[gpui_kit::test]
    fn kohaku_gems_can_be_read(cx: &mut TestAppContext) {
        let app = TestApp::start(&[], cx);
        for mode in [ThemePreference::Light, ThemePreference::Dark] {
            show(&app, ColorTheme::KohakuGems, mode, cx);
            let theme = cx.read(|cx| cx.theme().clone());
            let window = theme.background;
            let mut pairs = vec![
                ("text", theme.foreground, window),
                ("muted text", theme.muted_foreground, window),
                ("a selected row", theme.foreground, theme.list_active),
                ("menus", theme.popover_foreground, theme.popover),
                ("muted menus", theme.muted_foreground, theme.popover),
                ("sidebar", theme.sidebar_foreground, theme.sidebar),
                ("muted sidebar", sidebar_muted(&theme), theme.sidebar),
                ("status bar", theme.muted_foreground, theme.secondary),
                ("chips", theme.secondary_foreground, theme.secondary),
                ("buttons", theme.button_foreground, theme.button),
                (
                    "main buttons",
                    theme.button_primary_foreground,
                    theme.button_primary,
                ),
                (
                    "delete buttons",
                    theme.button_danger_foreground,
                    theme.button_danger,
                ),
                ("table heads", theme.table_head_foreground, theme.table_head),
                ("tabs", theme.tab_foreground, theme.tab_bar_segmented),
                ("active tab", theme.tab_active_foreground, theme.tab_active),
                ("links", theme.link, window),
                ("errors", theme.danger, window),
                ("warnings", theme.warning, window),
                ("success", theme.success, window),
                ("notices", theme.info, window),
                ("important things", theme.magenta, window),
            ];
            let syntax = &theme.highlight_theme.style.syntax;
            for name in [
                "attribute",
                "comment",
                "function",
                "keyword",
                "link_uri",
                "number",
                "property",
                "string",
                "string.escape",
                "text.code.span",
                "title",
                "type",
                "variable",
                "variable.special",
            ] {
                let color = syntax.style(name).and_then(|style| style.color);
                let color = color.unwrap_or_else(|| panic!("no color for {name}"));
                pairs.push((name, color, window));
                pairs.push((name, color, theme.muted));
            }
            for color in NoteColor::PRESETS {
                let paper = cx.read(|cx| note_palette_for(color, cx)).surface_bg;
                pairs.push(("links on paper", theme.link, paper));
                pairs.push(("muted text on paper", theme.muted_foreground, paper));
            }
            for (what, text, ground) in pairs {
                let contrast = legibility(text, ground, window);
                assert!(contrast >= 4.5, "{what}: {contrast}, {mode:?}");
            }
        }
    }

    /// gpui-component skips what it does not know, so a slip would go unnoticed.
    /// It also reads fewer names without tree-sitter, which Floret does not use.
    #[test]
    fn theme_files_say_nothing_in_vain() {
        fn check(written: &Value, read: &Value, path: &str) {
            assert!(!read.is_null(), "{path} is not a name in theme files");
            for (key, value) in written.as_object().into_iter().flatten() {
                check(value, &read[key], &format!("{path}/{key}"));
            }
            if let Some(color) = written.as_str().filter(|text| text.starts_with('#')) {
                let digits = &color[1..];
                let hex = digits.bytes().all(|digit| digit.is_ascii_hexdigit());
                assert!(hex && [6, 8].contains(&digits.len()), "{path}: {color}");
            }
        }
        let file: Value = serde_json::from_str(KOHAKU_GEMS).expect("JSON");
        let written = file["themes"].as_array().expect("themes");
        for (written, side) in written.iter().zip(sides(KOHAKU_GEMS)) {
            let read = serde_json::to_value(&*side).expect("serialize");
            check(written, &read, "");
        }
        let modes = sides(KOHAKU_GEMS).map(|side| side.mode.is_dark());
        assert_eq!(modes, [false, true]);
    }
}
