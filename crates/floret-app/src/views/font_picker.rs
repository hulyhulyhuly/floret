//! Font family pickers for Settings → Appearance: a searchable list of the
//! installed families, with the font of the theme or of the system on top.
//!
//! The installed families are listed by the platform text system, which can
//! take a moment, so the list is loaded in the background
//! ([`load_installed_fonts`]); until then the picker shows only the current
//! choice. A configured family that is not installed (a hand-edited config,
//! an uninstalled font) is still listed, marked "(not installed)": the app
//! keeps asking for it and GPUI draws with its fallback fonts meanwhile.

use std::sync::Arc;

use floret_core::config::AppConfig;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::select::{SearchableVec, Select, SelectEvent, SelectItem, SelectState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex};
use gpui_kit::{
    App, AppContext as _, Context, Div, Entity, InteractiveElement as _, ParentElement as _,
    SharedString, Styled as _, Subscription, Task, Window, div,
};

use crate::assets::Lucide;
use crate::state::FloretAppGlobal;
use crate::text::{AppText, tr_app, tr_app_fmt};
use crate::theme::{theme_file, ui_rems};

/// Which theme font a picker sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FontSlot {
    /// `AppConfig::ui_font_family`: the interface and rendered note text.
    Interface,
    /// `AppConfig::editor_font_family`: the editor and code.
    Editor,
}

impl FontSlot {
    pub(crate) fn get(self, config: &AppConfig) -> Option<&str> {
        match self {
            Self::Interface => config.ui_font_family.as_deref(),
            Self::Editor => config.editor_font_family.as_deref(),
        }
    }

    pub(crate) fn set(self, config: &mut AppConfig, family: Option<String>) {
        match self {
            Self::Interface => config.ui_font_family = family,
            Self::Editor => config.editor_font_family = family,
        }
    }

    /// The family in use as long as the user has not chosen one.
    fn default_label(self, cx: &App) -> SharedString {
        let file = theme_file(cx);
        let of_theme = match self {
            Self::Interface => &file.font_family,
            Self::Editor => &file.mono_font_family,
        };
        match of_theme {
            Some(font) => tr_app_fmt(cx, AppText::FontThemeDefault, &[("font", font)]).into(),
            None => tr_app(cx, AppText::FontSystemDefault).into(),
        }
    }

    fn reset_button_id(self) -> &'static str {
        match self {
            Self::Interface => "ui-font-reset",
            Self::Editor => "editor-font-reset",
        }
    }
}

/// One row of a font picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FontChoice {
    /// The family to save; `None` is the default.
    family: Option<SharedString>,
    label: SharedString,
}

impl SelectItem for FontChoice {
    type Value = Option<SharedString>;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &Self::Value {
        &self.family
    }

    fn matches(&self, query: &str) -> bool {
        matches_query(&self.label, query)
    }
}

/// Whether every word of `query` appears in `label`, ignoring case: "mono
/// jet" finds "JetBrains Mono".
fn matches_query(label: &str, query: &str) -> bool {
    let label = label.to_lowercase();
    query
        .split_whitespace()
        .all(|word| label.contains(&word.to_lowercase()))
}

/// The rows of a picker: the default, then the configured family if it is not
/// installed, then the installed families in alphabetical order (ignoring case).
///
/// `installed` is `None` while the list is loading; only the default and the
/// configured family are offered then, so the current choice still shows.
/// Names starting with `.` are GPUI's virtual families (`.SystemUIFont`),
/// which the system's default already stands for.
fn font_choices(
    installed: Option<&[String]>,
    configured: Option<&str>,
    default: SharedString,
    not_installed: impl FnOnce(&str) -> SharedString,
) -> Vec<FontChoice> {
    let family = |name: &str, label: SharedString| FontChoice {
        family: Some(SharedString::from(name.to_owned())),
        label,
    };
    let mut choices = vec![FontChoice {
        family: None,
        label: default,
    }];
    let Some(installed) = installed else {
        choices.extend(configured.map(|name| family(name, name.to_owned().into())));
        return choices;
    };

    let mut names: Vec<&str> = installed
        .iter()
        .map(|name| name.trim())
        .filter(|name| !name.is_empty() && !name.starts_with('.'))
        .collect();
    names.sort_by_cached_key(|name| (name.to_lowercase(), *name));
    names.dedup();
    if let Some(name) = configured
        && !names.contains(&name)
    {
        choices.push(family(name, not_installed(name)));
    }
    choices.extend(
        names
            .into_iter()
            .map(|name| family(name, name.to_owned().into())),
    );
    choices
}

pub(crate) type FontSelect = Entity<SelectState<SearchableVec<FontChoice>>>;

/// The picker's rows for the current config, locale and font list.
fn choices_for(slot: FontSlot, installed: Option<&[String]>, cx: &App) -> Vec<FontChoice> {
    let state = FloretAppGlobal::state(cx);
    font_choices(
        installed,
        slot.get(state.read(cx).config()),
        slot.default_label(cx),
        |name| tr_app_fmt(cx, AppText::FontNotInstalled, &[("font", &name)]).into(),
    )
}

/// The configured family of `slot`, as the picker's value.
fn configured_value(slot: FontSlot, cx: &App) -> Option<SharedString> {
    let state = FloretAppGlobal::state(cx);
    slot.get(state.read(cx).config())
        .map(|family| SharedString::from(family.to_owned()))
}

/// A picker for `slot`, showing the configured family. Choosing a row saves
/// it at once; the returned subscription must be kept.
pub(crate) fn new_font_select<V: 'static>(
    slot: FontSlot,
    installed: Option<&[String]>,
    window: &mut Window,
    cx: &mut Context<V>,
) -> (FontSelect, Subscription) {
    let items = SearchableVec::new(choices_for(slot, installed, cx));
    let select = cx.new(|cx| SelectState::new(items, None, window, cx).searchable(true));
    let selected = configured_value(slot, cx);
    select.update(cx, |select, cx| {
        select.set_selected_value(&selected, window, cx);
    });
    let subscription = cx.subscribe(
        &select,
        move |_, _, event: &SelectEvent<SearchableVec<FontChoice>>, cx| {
            // `None` would be a cleared selection, which the picker does not
            // offer; the default arrives as `Some(None)`.
            let SelectEvent::Confirm(Some(family)) = event else {
                return;
            };
            let family = family.as_ref().map(ToString::to_string);
            update_font(slot, family, cx);
        },
    );
    (select, subscription)
}

/// Rebuilds the rows (labels follow the locale; the font list may have
/// loaded) and selects the configured family, which a page reset or another
/// window may have changed.
pub(crate) fn sync_font_select(
    select: &FontSelect,
    slot: FontSlot,
    installed: Option<&[String]>,
    window: &mut Window,
    cx: &mut App,
) {
    let items = SearchableVec::new(choices_for(slot, installed, cx));
    let selected = configured_value(slot, cx);
    select.update(cx, |select, cx| {
        select.set_items(items, window, cx);
        select.set_selected_value(&selected, window, cx);
    });
}

/// The picker and a button that goes back to the default.
pub(crate) fn font_field(select: &FontSelect, slot: FontSlot, loading: bool, cx: &App) -> Div {
    let customized = configured_value(slot, cx).is_some();
    h_flex()
        .w(ui_rems(248.))
        .max_w_full()
        .gap_1()
        .items_center()
        .child(
            // A long name does not push the button aside.
            div().flex_1().min_w_0().child(
                Select::new(select)
                    .small()
                    .w_full()
                    .menu_width(ui_rems(260.))
                    .search_placeholder(tr_app(cx, AppText::SearchFonts))
                    .empty(move |_, cx| {
                        div()
                            .p_2()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(tr_app(
                                cx,
                                if loading {
                                    AppText::FontsLoading
                                } else {
                                    AppText::NoMatchingFonts
                                },
                            ))
                    }),
            ),
        )
        .child(
            Button::new(slot.reset_button_id())
                .debug_selector(|| "font-reset".into())
                .icon(Lucide::RotateCcw)
                .ghost()
                .small()
                .tooltip(tr_app(cx, AppText::UseDefaultFont))
                .disabled(!customized)
                .on_click(move |_, _, cx| update_font(slot, None, cx)),
        )
}

/// Saves `family` (or the default) for `slot`.
pub(crate) fn update_font(slot: FontSlot, family: Option<String>, cx: &mut App) {
    let state = FloretAppGlobal::state(cx);
    let mut config = state.read(cx).config().clone();
    slot.set(&mut config, family);
    state.update(cx, |state, cx| state.save_config(&config, cx));
}

/// Lists the installed font families on a background thread: the platform
/// text system can take a noticeable moment to enumerate them.
pub(crate) fn load_installed_fonts(cx: &App) -> Task<Arc<[String]>> {
    let text_system = cx.text_system().clone();
    cx.background_executor()
        .spawn(async move { text_system.all_font_names().into() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choices(
        installed: Option<&[&str]>,
        configured: Option<&str>,
    ) -> Vec<(Option<String>, String)> {
        let installed: Option<Vec<String>> =
            installed.map(|names| names.iter().map(|name| (*name).to_owned()).collect());
        font_choices(
            installed.as_deref(),
            configured,
            "System Default".into(),
            |name| format!("{name} (not installed)").into(),
        )
        .into_iter()
        .map(|choice| {
            (
                choice.family.map(|family| family.to_string()),
                choice.label.to_string(),
            )
        })
        .collect()
    }

    fn family(name: &str) -> (Option<String>, String) {
        (Some(name.to_owned()), name.to_owned())
    }

    fn system_default() -> (Option<String>, String) {
        (None, "System Default".to_owned())
    }

    #[test]
    fn system_default_comes_first_then_families_alphabetically() {
        let installed = [
            "Segoe UI",
            "arial",
            ".SystemUIFont",
            "Consolas",
            "  ",
            "Arial Black",
        ];
        assert_eq!(
            choices(Some(&installed), None),
            [
                system_default(),
                family("arial"),
                family("Arial Black"),
                family("Consolas"),
                family("Segoe UI"),
            ]
        );
    }

    #[test]
    fn duplicate_names_are_listed_once() {
        assert_eq!(
            choices(Some(&["Inter", "Inter ", "Inter"]), Some("Inter")),
            [system_default(), family("Inter")]
        );
    }

    #[test]
    fn a_missing_configured_family_is_kept_and_marked() {
        assert_eq!(
            choices(Some(&["Consolas"]), Some("Fira Code")),
            [
                system_default(),
                (
                    Some("Fira Code".to_owned()),
                    "Fira Code (not installed)".to_owned()
                ),
                family("Consolas"),
            ]
        );
    }

    #[test]
    fn the_current_choice_shows_while_fonts_load() {
        assert_eq!(choices(None, None), [system_default()]);
        assert_eq!(
            choices(None, Some("Fira Code")),
            [system_default(), family("Fira Code")]
        );
    }

    #[test]
    fn search_matches_every_word_in_any_order() {
        assert!(matches_query("JetBrains Mono", ""));
        assert!(matches_query("JetBrains Mono", "mono"));
        assert!(matches_query("JetBrains Mono", "mono jet"));
        assert!(matches_query("Noto Sans TC", "  sans   tc "));
        assert!(!matches_query("JetBrains Mono", "mono serif"));
        assert!(matches_query("微軟正黑體", "正黑"));
    }

    #[test]
    fn slots_read_and_write_their_own_family() {
        let mut config = AppConfig::default();
        FontSlot::Interface.set(&mut config, Some("Inter".into()));
        FontSlot::Editor.set(&mut config, Some("Fira Code".into()));
        assert_eq!(FontSlot::Interface.get(&config), Some("Inter"));
        assert_eq!(FontSlot::Editor.get(&config), Some("Fira Code"));
        FontSlot::Interface.set(&mut config, None);
        assert_eq!(config.ui_font_family, None);
        assert_eq!(config.editor_font_family.as_deref(), Some("Fira Code"));
    }
}
