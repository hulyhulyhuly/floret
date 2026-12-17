//! The settings window.
//!
//! Wave 3A covers the settings with immediate, app-wide effects — theme,
//! language, tray, launch at login, auto-save and raw HTML — each applied
//! through [`AppState::save_config`]. Wave 3B adds the remaining pages
//! (editor metrics, tiles, shortcuts, data folder).

use floret_core::config::{AppConfig, ThemePreference};
use floret_core::i18n::{Locale, TextKey};
use gpui_kit::component::button::{Button, ButtonGroup};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{
    ActiveTheme as _, Selectable as _, Sizable as _, StyledExt as _, TitleBar, h_flex, v_flex,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Window, div, size,
};

use crate::state::{AppState, FloretAppGlobal, WindowSlot};
use crate::text::tr;
use crate::views::widgets::blossom_badge;
use crate::views::{centered_window_options, open_in_slot};

/// Opens the settings window, or focuses it.
pub fn open_settings_window(cx: &mut App) {
    let options = centered_window_options(560., 520., size(420., 360.), cx);
    open_in_slot(WindowSlot::Settings, options, cx, |window, cx| {
        window.set_window_title(tr(cx, TextKey::Settings));
        cx.new(SettingsView::new)
    });
}

pub struct SettingsView {
    app: Entity<AppState>,
}

impl SettingsView {
    fn new(cx: &mut Context<Self>) -> Self {
        let app = FloretAppGlobal::state(cx);
        cx.observe(&app, |_, _, cx| cx.notify()).detach();
        Self { app }
    }
}

/// Applies `change` to a copy of the config and saves it.
fn update_config(cx: &mut App, change: impl FnOnce(&mut AppConfig)) {
    let state = FloretAppGlobal::state(cx);
    let mut config = state.read(cx).config().clone();
    change(&mut config);
    state.update(cx, |state, cx| state.save_config(&config, cx));
}

/// One labeled row.
fn row(label: impl Into<SharedString>, control: impl IntoElement, cx: &App) -> AnyElement {
    h_flex()
        .w_full()
        .py_2()
        .gap_4()
        .items_center()
        .justify_between()
        .border_b_1()
        .border_color(cx.theme().border)
        .child(div().text_sm().child(label.into()))
        .child(control)
        .into_any_element()
}

fn section(title: impl Into<SharedString>, cx: &App) -> AnyElement {
    div()
        .pt_4()
        .pb_1()
        .text_xs()
        .font_semibold()
        .text_color(cx.theme().muted_foreground)
        .child(title.into())
        .into_any_element()
}

fn switch(
    id: &'static str,
    checked: bool,
    apply: impl Fn(&mut AppConfig, bool) + 'static,
) -> Switch {
    Switch::new(id)
        .checked(checked)
        .on_click(move |checked: &bool, _, cx| {
            let checked = *checked;
            update_config(cx, |config| apply(config, checked));
        })
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let config = self.app.read(cx).config().clone();
        let theme = cx.theme().clone();

        let themes = [
            ThemePreference::System,
            ThemePreference::Light,
            ThemePreference::Dark,
        ];
        let theme_group = themes.iter().enumerate().fold(
            ButtonGroup::new("theme").small(),
            |group, (ix, preference)| {
                group.child(
                    Button::new(("theme", ix))
                        .label(tr(cx, TextKey::from(*preference)))
                        .selected(config.theme == *preference),
                )
            },
        );
        let theme_group = theme_group.on_click(move |clicked: &Vec<usize>, _, cx| {
            if let Some(preference) = clicked.first().and_then(|ix| themes.get(*ix)).copied() {
                update_config(cx, |config| config.theme = preference);
            }
        });

        // `None` follows the OS language.
        let locales: Vec<Option<Locale>> = std::iter::once(None)
            .chain(Locale::ALL.into_iter().map(Some))
            .collect();
        let language_group = locales.iter().enumerate().fold(
            ButtonGroup::new("language").small(),
            |group, (ix, locale)| {
                let label: SharedString = match locale {
                    None => tr(cx, TextKey::LanguageSystem).into(),
                    Some(locale) => locale.native_name().into(),
                };
                group.child(
                    Button::new(("language", ix))
                        .label(label)
                        .selected(config.locale == *locale),
                )
            },
        );
        let language_group = language_group.on_click(move |clicked: &Vec<usize>, _, cx| {
            if let Some(locale) = clicked.first().and_then(|ix| locales.get(*ix)).copied() {
                update_config(cx, |config| config.locale = locale);
            }
        });

        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                TitleBar::new().child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(blossom_badge())
                        .child(div().font_semibold().child(tr(cx, TextKey::Settings))),
                ),
            )
            .child(
                v_flex()
                    .id("settings-scroll")
                    .flex_1()
                    .min_h_0()
                    .px_6()
                    .pb_6()
                    .overflow_y_scrollbar()
                    .child(section(tr(cx, TextKey::SettingsAppearance), cx))
                    .child(row(tr(cx, TextKey::Theme), theme_group, cx))
                    .child(row(tr(cx, TextKey::Language), language_group, cx))
                    .child(section(tr(cx, TextKey::SettingsGeneral), cx))
                    .child(row(
                        tr(cx, TextKey::CloseToTray),
                        switch("close-to-tray", config.close_to_tray, |c, v| {
                            c.close_to_tray = v;
                        }),
                        cx,
                    ))
                    .child(row(
                        tr(cx, TextKey::LaunchAtLogin),
                        switch("launch-at-login", config.launch_at_login, |c, v| {
                            c.launch_at_login = v;
                        }),
                        cx,
                    ))
                    .child(section(tr(cx, TextKey::SettingsEditor), cx))
                    .child(row(
                        tr(cx, TextKey::AutoSave),
                        switch("auto-save", config.auto_save, |c, v| c.auto_save = v),
                        cx,
                    ))
                    .child(row(
                        tr(cx, TextKey::RenderRawHtml),
                        switch("raw-html", config.render_raw_html, |c, v| {
                            c.render_raw_html = v;
                        }),
                        cx,
                    )),
            )
    }
}
