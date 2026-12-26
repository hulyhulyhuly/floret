//! The settings window: every [`AppConfig`] option, in pages (General,
//! Appearance, Editor, Desktop Tiles, Shortcuts, Storage). The Integrations page
//! is about the computer instead, see [`crate::integrations`].
//!
//! The Shortcuts page edits the system-wide shortcuts and lists every in-app
//! shortcut, read from [`crate::actions::SHORTCUTS`] like the key bindings
//! themselves. `Ctrl/Cmd+/` opens it directly ([`open_settings_window_at`]).
//!
//! Each change is saved at once through [`AppState::save_config`], which
//! also applies its side effects (locale, theme, launch at login, global
//! shortcuts, data folder). Pages offer "reset" for options with a default.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use floret_core::config::{
    AUTO_SAVE_DELAY_MS_RANGE, AppConfig, ColorTheme, DEFAULT_UI_SCALE, FONT_SIZE_RANGE,
    MAX_OWN_COLORS, PAPER_TINT_RANGE, TAB_INDENT_SIZE_RANGE, TILE_OPACITY_RANGE, ThemePreference,
    UI_SCALE_RANGE, ui_scale_percent,
};
use floret_core::i18n::{Locale, TextKey};
use floret_core::model::ViewMode;
use floret_platform::hotkey::HotkeyAction;
use floret_platform::window_ext::WindowCapabilities;
use gpui_kit::component::button::{Button, ButtonVariant};
use gpui_kit::component::dialog::DialogButtonProps;
use gpui_kit::component::setting::{
    NumberFieldOptions, SelectIndex, SettingField, SettingGroup, SettingItem, SettingPage,
    Settings, SettingsState,
};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, WindowExt as _, h_flex,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Axis, Context, Div, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Subscription, WeakEntity, Window, div,
    size,
};

use crate::actions::{SHORTCUTS, Shortcut, ShortcutGroup};
use crate::assets::Lucide;
use crate::integrations::Integrations;
use crate::state::{AppEvent, AppState, FloretAppGlobal, WindowSlot};
use crate::text::{AppText, tr, tr_app, tr_app_fmt, tr_fmt};
use crate::theme::ui_rems;
use crate::updates::Updates;
use crate::views::color_palette::{ColorTarget, PRESET_COLUMNS, Swatches};
use crate::views::font_picker::{
    FontSelect, FontSlot, font_field, load_installed_fonts, new_font_select, sync_font_select,
    update_font,
};
use crate::views::integrations::integrations_page;
use crate::views::shortcuts::{ShortcutEditor, action_label};
use crate::views::updates::updates_group;
use crate::views::widgets::{blossom_badge, key_cap, keystroke_caps, show_window_toast, title_bar};
use crate::views::{centered_window_options, open_in_slot, update_view_in};

/// A page of the settings window, in sidebar order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsPage {
    General,
    Appearance,
    Editor,
    Tiles,
    Shortcuts,
    Integrations,
    Storage,
}

impl SettingsPage {
    const ALL: [Self; 7] = [
        Self::General,
        Self::Appearance,
        Self::Editor,
        Self::Tiles,
        Self::Shortcuts,
        Self::Integrations,
        Self::Storage,
    ];

    /// Position in the sidebar, which is the page index `Settings` uses.
    fn index(self) -> usize {
        Self::ALL
            .iter()
            .position(|page| *page == self)
            .unwrap_or_default()
    }
}

/// Opens the settings window, or focuses it on the page it shows.
pub fn open_settings_window(cx: &mut App) {
    open_settings(None, cx);
}

/// Opens the settings window on `page`, or focuses it and switches to `page`.
pub fn open_settings_window_at(page: SettingsPage, cx: &mut App) {
    open_settings(Some(page), cx);
}

fn open_settings(page: Option<SettingsPage>, cx: &mut App) {
    let open = FloretAppGlobal::state(cx).read(cx).windows.settings_window;
    if let (Some(page), Some(handle)) = (page, open) {
        update_view_in(handle, cx, |view: &mut SettingsView, _, cx| {
            view.show_page(page, cx);
        });
    }
    let options = centered_window_options(820., 600., size(620., 440.), cx);
    open_in_slot(WindowSlot::Settings, options, cx, move |window, cx| {
        window.set_window_title(tr(cx, TextKey::Settings));
        cx.new(|cx| SettingsView::new(page.unwrap_or(SettingsPage::General), window, cx))
    });
}

/// Value of the "follow the OS" language choice in the language dropdown.
const SYSTEM_LOCALE: &str = "system";

pub struct SettingsView {
    app: Entity<AppState>,
    /// The page on display; owned here so other windows can switch it.
    settings_state: Entity<SettingsState>,
    /// The page that was on display when it last changed.
    shown_page: usize,
    shortcuts: Vec<(HotkeyAction, Entity<ShortcutEditor>)>,
    /// Tile opacity in percent.
    opacity: Entity<SliderState>,
    /// UI scale in percent.
    ui_scale: Entity<SliderState>,
    /// Paper tint in percent.
    paper_tint: Entity<SliderState>,
    ui_font: FontSelect,
    editor_font: FontSelect,
    /// The installed font families, once listed (see
    /// [`load_installed_fonts`]).
    installed_fonts: Option<Arc<[String]>>,
    cleaning_images: bool,
    _subscriptions: Vec<Subscription>,
}

impl SettingsView {
    fn new(page: SettingsPage, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let app = FloretAppGlobal::state(cx);
        let settings_state = cx.new(|cx| {
            let mut state = SettingsState::new(window, cx);
            state.set_selected_index(page_index(page), cx);
            state
        });
        let shortcuts = HotkeyAction::ALL
            .into_iter()
            .map(|action| (action, cx.new(|cx| ShortcutEditor::new(action, window, cx))))
            .collect();
        let percent = whole_percent(app.read(cx).config().tile_opacity);
        let opacity = cx.new(|_| {
            SliderState::new()
                .min(whole_percent(*TILE_OPACITY_RANGE.start()))
                .max(whole_percent(*TILE_OPACITY_RANGE.end()))
                .step(5.)
                .default_value(percent)
        });
        let tint_percent = whole_percent(app.read(cx).config().paper_tint);
        let paper_tint = cx.new(|_| {
            SliderState::new()
                .min(whole_percent(*PAPER_TINT_RANGE.start()))
                .max(whole_percent(*PAPER_TINT_RANGE.end()))
                .step(5.)
                .default_value(tint_percent)
        });
        let scale_percent = f32::from(ui_scale_percent(app.read(cx).config().ui_scale));
        let ui_scale = cx.new(|_| {
            SliderState::new()
                .min(f32::from(ui_scale_percent(*UI_SCALE_RANGE.start())))
                .max(f32::from(ui_scale_percent(*UI_SCALE_RANGE.end())))
                .step(5.)
                .default_value(scale_percent)
        });
        let (ui_font, ui_font_subscription) =
            new_font_select(FontSlot::Interface, None, window, cx);
        let (editor_font, editor_font_subscription) =
            new_font_select(FontSlot::Editor, None, window, cx);
        let subscriptions = vec![
            cx.observe(&app, |_, _, cx| cx.notify()),
            cx.observe(&Updates::global(cx), |_, _, cx| cx.notify()),
            cx.observe(&Integrations::global(cx), |_, _, cx| cx.notify()),
            cx.observe(&settings_state, |this, state, cx| {
                let page = state.read(cx).selected_index().page_ix;
                if page != std::mem::replace(&mut this.shown_page, page) {
                    page_opened(page, cx);
                }
            }),
            cx.subscribe_in(&app, window, Self::on_app_event),
            // Dragging previews the number; the tiles change on release.
            cx.subscribe(&opacity, |_, _, event: &SliderEvent, cx| match event {
                SliderEvent::Release(value) => {
                    let opacity = value.end() / 100.;
                    update_config(cx, |config| config.tile_opacity = opacity);
                }
                SliderEvent::Change(_) => cx.notify(),
            }),
            cx.subscribe(&paper_tint, |_, _, event: &SliderEvent, cx| match event {
                SliderEvent::Release(value) => {
                    let tint = value.end() / 100.;
                    update_config(cx, |config| config.paper_tint = tint);
                }
                SliderEvent::Change(_) => cx.notify(),
            }),
            // The same for the UI scale: rescaling every window while the
            // thumb moves would pull the slider away from the pointer.
            cx.subscribe(&ui_scale, |_, _, event: &SliderEvent, cx| match event {
                SliderEvent::Release(value) => {
                    let scale = value.end() / 100.;
                    update_config(cx, |config| config.ui_scale = scale);
                }
                SliderEvent::Change(_) => cx.notify(),
            }),
            ui_font_subscription,
            editor_font_subscription,
        ];

        let load_fonts = load_installed_fonts(cx);
        cx.spawn_in(window, async move |this, cx| {
            let fonts = load_fonts.await;
            this.update_in(cx, |this, window, cx| {
                this.installed_fonts = Some(fonts);
                this.sync_font_selects(window, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        page_opened(page.index(), cx);

        Self {
            app,
            settings_state,
            shown_page: page.index(),
            shortcuts,
            opacity,
            ui_scale,
            paper_tint,
            ui_font,
            editor_font,
            installed_fonts: None,
            cleaning_images: false,
            _subscriptions: subscriptions,
        }
    }

    /// Shows the configured fonts (and the current locale's labels) in the
    /// font pickers.
    fn sync_font_selects(&self, window: &mut Window, cx: &mut App) {
        let installed = self.installed_fonts.as_deref();
        sync_font_select(&self.ui_font, FontSlot::Interface, installed, window, cx);
        sync_font_select(&self.editor_font, FontSlot::Editor, installed, window, cx);
    }

    fn on_app_event(
        &mut self,
        _: &Entity<AppState>,
        event: &AppEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            AppEvent::ConfigChanged => {
                window.set_window_title(tr(cx, TextKey::Settings));
                // A page reset can change the opacity behind the slider, and
                // keyboard zoom the UI scale.
                let config = self.app.read(cx).config();
                let opacity = whole_percent(config.tile_opacity);
                let tint = whole_percent(config.paper_tint);
                let scale = f32::from(ui_scale_percent(config.ui_scale));
                sync_slider(&self.opacity, opacity, window, cx);
                sync_slider(&self.paper_tint, tint, window, cx);
                sync_slider(&self.ui_scale, scale, window, cx);
                self.sync_font_selects(window, cx);
            }
            AppEvent::Toast { message, is_error } if window.is_window_active() => {
                show_window_toast(message.clone(), *is_error, window, cx);
            }
            _ => {}
        }
    }

    fn show_page(&mut self, page: SettingsPage, cx: &mut Context<Self>) {
        self.settings_state.update(cx, |state, cx| {
            state.set_selected_index(page_index(page), cx);
        });
    }

    // ----- Storage actions -----------------------------------------------

    fn choose_data_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dialog = rfd::AsyncFileDialog::new()
            .set_parent(window)
            .set_title(tr_app(cx, AppText::MigrateDataDirectory));
        cx.spawn_in(window, async move |_, cx| {
            let Some(folder) = dialog.pick_folder().await else {
                return;
            };
            let target = folder.path().to_path_buf();
            cx.update(|window, cx| confirm_migration(target, window, cx))
                .ok();
        })
        .detach();
    }

    fn clean_images(&mut self, cx: &mut Context<Self>) {
        // Deleting images while the folder is being copied would fail the
        // copy; the button is disabled then, this guards the action too.
        if self.cleaning_images || self.app.read(cx).is_migrating() {
            return;
        }
        self.cleaning_images = true;
        cx.notify();
        // Unsaved text may reference a freshly pasted image.
        self.app.update(cx, |state, cx| state.request_flush(cx));
        let store = self.app.read(cx).shared_store();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { store.clean_unused_images() })
                .await;
            this.update(cx, |this, cx| {
                this.cleaning_images = false;
                let (message, is_error) = match result {
                    Ok(count) => (
                        tr_fmt(cx, TextKey::CleanUnusedImagesDone, &[("count", &count)]),
                        false,
                    ),
                    Err(error) => (
                        tr_app_fmt(cx, AppText::CleanImagesFailed, &[("error", &error)]),
                        true,
                    ),
                };
                this.app
                    .update(cx, |state, cx| state.toast(message, is_error, cx));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // ----- Pages ---------------------------------------------------------

    fn general_page(&self, cx: &App) -> SettingPage {
        let defaults = AppConfig::default();
        let mut languages: Vec<(SharedString, SharedString)> =
            vec![(SYSTEM_LOCALE.into(), tr(cx, TextKey::LanguageSystem).into())];
        languages.extend(
            Locale::ALL
                .into_iter()
                .map(|locale| (locale.tag().into(), locale.native_name().into())),
        );
        let tray = crate::platform_runtime::tray_active(cx);

        SettingPage::new(tr(cx, TextKey::SettingsGeneral))
            .icon(Icon::new(Lucide::Settings2))
            .group(
                SettingGroup::new()
                    .item(
                        SettingItem::new(
                            tr(cx, TextKey::Language),
                            SettingField::dropdown(
                                languages,
                                |cx| {
                                    read_config(cx, |c| {
                                        c.locale.map_or(SYSTEM_LOCALE, Locale::tag).into()
                                    })
                                },
                                |value, cx| {
                                    update_config(cx, |c| {
                                        c.locale = if value == SYSTEM_LOCALE {
                                            None
                                        } else {
                                            Locale::from_tag(&value)
                                        };
                                    });
                                },
                            )
                            .default_value(SYSTEM_LOCALE),
                        )
                        .description(tr_app(cx, AppText::LanguageHint)),
                    )
                    .item(
                        switch_item(
                            tr(cx, TextKey::LaunchAtLogin),
                            |c| c.launch_at_login,
                            |c, v| c.launch_at_login = v,
                            defaults.launch_at_login,
                        )
                        .description(tr_app(cx, AppText::LaunchAtLoginHint)),
                    )
                    .item(
                        switch_item(
                            tr(cx, TextKey::CloseToTray),
                            |c| c.close_to_tray,
                            |c, v| c.close_to_tray = v,
                            defaults.close_to_tray,
                        )
                        .description(tr_app(
                            cx,
                            if tray {
                                AppText::CloseToTrayHint
                            } else {
                                AppText::NoTrayHint
                            },
                        ))
                        .disabled(!tray),
                    ),
            )
            .group(updates_group(cx))
    }

    fn appearance_page(&self, cx: &App) -> SettingPage {
        let defaults = AppConfig::default();
        let themes = ColorTheme::ALL.map(|theme| (theme.name().into(), theme.name().into()));
        let modes: Vec<(SharedString, SharedString)> = ThemePreference::ALL
            .into_iter()
            .map(|theme| (theme_value(theme).into(), tr(cx, theme.into()).into()))
            .collect();
        let ui_scale = self.ui_scale.clone();
        let paper_tint = self.paper_tint.clone();
        let fonts_loading = self.installed_fonts.is_none();
        SettingPage::new(tr(cx, TextKey::SettingsAppearance))
            .icon(Icon::new(Lucide::Palette))
            .group(
                SettingGroup::new()
                    .item(
                        SettingItem::new(
                            tr(cx, TextKey::Theme),
                            SettingField::dropdown(
                                themes.to_vec(),
                                |cx| read_config(cx, |c| c.color_theme.name().into()),
                                |value, cx| {
                                    if let Some(theme) = ColorTheme::ALL
                                        .into_iter()
                                        .find(|theme| theme.name() == value.as_ref())
                                    {
                                        update_config(cx, |c| c.color_theme = theme);
                                    }
                                },
                            )
                            .default_value(defaults.color_theme.name()),
                        )
                        .description(tr_app(cx, AppText::ThemeHint)),
                    )
                    .item(SettingItem::new(
                        tr_app(cx, AppText::ColorMode),
                        SettingField::dropdown(
                            modes,
                            |cx| read_config(cx, |c| theme_value(c.theme).into()),
                            |value, cx| {
                                if let Some(theme) = ThemePreference::ALL
                                    .into_iter()
                                    .find(|theme| theme_value(*theme) == value.as_ref())
                                {
                                    update_config(cx, |c| c.theme = theme);
                                }
                            },
                        )
                        .default_value(theme_value(defaults.theme)),
                    ))
                    .item(
                        SettingItem::new(
                            tr_app(cx, AppText::UiScale),
                            SettingField::render(move |_, _, cx| percent_slider(&ui_scale, cx))
                                .on_reset(
                                    |cx| {
                                        read_config(cx, |c| {
                                            ui_scale_percent(c.ui_scale)
                                                != ui_scale_percent(DEFAULT_UI_SCALE)
                                        })
                                    },
                                    |_, cx| update_config(cx, |c| c.ui_scale = DEFAULT_UI_SCALE),
                                ),
                        )
                        .layout(WIDE_FIELD)
                        .description(tr_app(cx, AppText::UiScaleHint)),
                    )
                    .item(font_item(
                        FontSlot::Interface,
                        &self.ui_font,
                        fonts_loading,
                        cx,
                    ))
                    .item(font_item(
                        FontSlot::Editor,
                        &self.editor_font,
                        fonts_loading,
                        cx,
                    ))
                    .item(number_item(
                        tr(cx, TextKey::FontSize),
                        NumberFieldOptions {
                            min: f64::from(*FONT_SIZE_RANGE.start()),
                            max: f64::from(*FONT_SIZE_RANGE.end()),
                            step: 1.,
                        },
                        |c| f64::from(c.font_size),
                        |c, v| c.font_size = v.round() as u16,
                        f64::from(defaults.font_size),
                    ))
                    .item(SettingItem::new(
                        tr(cx, TextKey::DefaultNoteColor),
                        SettingField::render(|_, _, cx| default_note_color(cx)),
                    ))
                    .item(
                        SettingItem::new(
                            tr_app(cx, AppText::PaperTint),
                            SettingField::render(move |_, _, cx| percent_slider(&paper_tint, cx))
                                .on_reset(
                                    move |cx| {
                                        read_config(cx, |c| {
                                            whole_percent(c.paper_tint)
                                                != whole_percent(defaults.paper_tint)
                                        })
                                    },
                                    move |_, cx| {
                                        update_config(cx, |c| c.paper_tint = defaults.paper_tint);
                                    },
                                ),
                        )
                        .layout(WIDE_FIELD)
                        .description(tr_app(cx, AppText::PaperTintHint)),
                    ),
            )
    }

    fn editor_page(&self, cx: &App) -> SettingPage {
        let defaults = AppConfig::default();
        let auto_save = self.app.read(cx).config().auto_save;
        let modes: Vec<(SharedString, SharedString)> = ViewMode::ALL
            .into_iter()
            .map(|mode| (view_mode_value(mode).into(), tr(cx, mode.into()).into()))
            .collect();
        SettingPage::new(tr(cx, TextKey::SettingsEditor))
            .icon(Icon::new(Lucide::PencilLine))
            .group(
                SettingGroup::new()
                    .item(SettingItem::new(
                        tr(cx, TextKey::DefaultViewMode),
                        SettingField::dropdown(
                            modes,
                            |cx| read_config(cx, |c| view_mode_value(c.default_view_mode).into()),
                            |value, cx| {
                                if let Some(mode) = ViewMode::ALL
                                    .into_iter()
                                    .find(|mode| view_mode_value(*mode) == value.as_ref())
                                {
                                    update_config(cx, |c| c.default_view_mode = mode);
                                }
                            },
                        )
                        .default_value(view_mode_value(defaults.default_view_mode)),
                    ))
                    .item(switch_item(
                        tr(cx, TextKey::AutoSave),
                        |c| c.auto_save,
                        |c, v| c.auto_save = v,
                        defaults.auto_save,
                    ))
                    .item(
                        number_item(
                            tr(cx, TextKey::AutoSaveDelay),
                            NumberFieldOptions {
                                min: *AUTO_SAVE_DELAY_MS_RANGE.start() as f64,
                                max: *AUTO_SAVE_DELAY_MS_RANGE.end() as f64,
                                step: 50.,
                            },
                            |c| c.auto_save_delay_ms as f64,
                            |c, v| c.auto_save_delay_ms = v.round() as u64,
                            defaults.auto_save_delay_ms as f64,
                        )
                        .disabled(!auto_save),
                    )
                    .item(number_item(
                        tr(cx, TextKey::TabIndentSize),
                        NumberFieldOptions {
                            min: f64::from(*TAB_INDENT_SIZE_RANGE.start()),
                            max: f64::from(*TAB_INDENT_SIZE_RANGE.end()),
                            step: 1.,
                        },
                        |c| f64::from(c.tab_indent_size),
                        |c, v| c.tab_indent_size = v.round() as u8,
                        f64::from(defaults.tab_indent_size),
                    ))
                    .item(switch_item(
                        tr(cx, TextKey::RenderRawHtml),
                        |c| c.render_raw_html,
                        |c, v| c.render_raw_html = v,
                        defaults.render_raw_html,
                    )),
            )
    }

    fn tiles_page(&self, cx: &App) -> SettingPage {
        let defaults = AppConfig::default();
        let capabilities = WindowCapabilities::current();
        let slider = self.opacity.clone();
        let group = SettingGroup::new()
            .item(switch_item(
                tr(cx, TextKey::TileRenderMarkdown),
                |c| c.tile_render_markdown,
                |c, v| c.tile_render_markdown = v,
                defaults.tile_render_markdown,
            ))
            .item(switch_item(
                tr(cx, TextKey::TileDoubleClickToEdit),
                |c| c.tile_double_click_to_edit,
                |c, v| c.tile_double_click_to_edit = v,
                defaults.tile_double_click_to_edit,
            ))
            .item(
                SettingItem::new(
                    tr(cx, TextKey::TileOpacity),
                    SettingField::render(move |_, _, cx| percent_slider(&slider, cx)),
                )
                .layout(WIDE_FIELD)
                .description(tr_app(cx, AppText::TileOpacityHint)),
            );
        let links = switch_item(
            tr_app(cx, AppText::TileLinks),
            |c| c.tile_links,
            |c, v| c.tile_links = v,
            defaults.tile_links,
        )
        .description(tr_app(cx, AppText::TileLinksHint));
        let resonance = switch_item(
            tr_app(cx, AppText::TileLinkResonance),
            |c| c.tile_link_resonance,
            |c, v| c.tile_link_resonance = v,
            defaults.tile_link_resonance,
        )
        .description(tr_app(cx, AppText::TileLinkResonanceHint));
        let snapping = capabilities.placement.then(|| {
            switch_item(
                tr_app(cx, AppText::TileSnapping),
                |c| c.tile_snapping,
                |c, v| c.tile_snapping = v,
                defaults.tile_snapping,
            )
            .description(tr_app(cx, AppText::TileSnappingHint))
        });
        let experiments = SettingGroup::new()
            .title(tr_app(cx, AppText::Experiments))
            .item(links)
            .item(resonance)
            .items(snapping);
        let page = SettingPage::new(tr(cx, TextKey::SettingsTiles))
            .icon(Icon::new(Lucide::StickyNote))
            .group(group)
            .group(experiments);
        if capabilities.always_on_top || capabilities.desktop_layer {
            page
        } else {
            page.description(tr_app(cx, AppText::TileLayersUnavailable))
        }
    }

    fn shortcuts_page(&self, cx: &App) -> SettingPage {
        let hint = if crate::platform_runtime::hotkeys_available(cx) {
            AppText::ShortcutsHint
        } else {
            AppText::ShortcutsUnavailable
        };
        let items = self.shortcuts.iter().map(|(action, editor)| {
            let editor = editor.clone();
            SettingItem::new(
                tr(cx, action_label(*action)),
                SettingField::render(move |_, _, _| editor.clone()),
            )
        });
        let global = SettingGroup::new()
            .title(tr_app(cx, AppText::GlobalShortcuts))
            .description(tr_app(cx, hint))
            .items(items);
        let page = SettingPage::new(tr(cx, TextKey::SettingsShortcuts))
            .icon(Icon::new(Lucide::Keyboard))
            .description(tr_app(cx, AppText::InAppShortcutsHint))
            .resettable(false)
            .group(global);
        ShortcutGroup::ALL.into_iter().fold(page, |page, group| {
            let rows = SHORTCUTS
                .iter()
                .filter(|shortcut| shortcut.listed && shortcut.scope.group() == group)
                .map(|shortcut| {
                    SettingItem::new(
                        shortcut.label.text(cx),
                        SettingField::render(move |_, _, cx| shortcut_keys(shortcut, cx)),
                    )
                });
            // The titles alone are too quiet to tell the groups of a long
            // list apart.
            page.group(
                SettingGroup::new()
                    .title(group.title(cx))
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .items(rows),
            )
        })
    }

    fn storage_page(&self, cx: &mut Context<Self>) -> SettingPage {
        let data_dir: PathBuf = self.app.read(cx).store().data_dir().to_path_buf();
        let shown_dir: SharedString = data_dir.display().to_string().into();
        let cleaning = self.cleaning_images;
        let migration = self.app.read(cx).migration_target().map(Path::to_path_buf);
        let migrating = migration.is_some();
        let migrate_description = match &migration {
            Some(target) => tr_app_fmt(cx, AppText::MigratingData, &[("path", &target.display())]),
            None => tr_app(cx, AppText::MigrateDataHint).to_owned(),
        };
        let view = cx.entity().downgrade();
        let migrate_view = view.clone();

        SettingPage::new(tr(cx, TextKey::SettingsStorage))
            .icon(Icon::new(Lucide::HardDrive))
            .resettable(false)
            .group(
                SettingGroup::new()
                    .item(
                        SettingItem::new(
                            tr(cx, TextKey::DataDirectory),
                            SettingField::render(move |_, _, cx| {
                                let dir = data_dir.clone();
                                h_flex()
                                    .w_full()
                                    .gap_2()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_sm()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(shown_dir.clone()),
                                    )
                                    .child(
                                        Button::new("open-data-folder")
                                            .icon(Lucide::FolderOpen)
                                            .label(tr(cx, TextKey::OpenDataFolder))
                                            .outline()
                                            .small()
                                            .on_click(move |_, _, cx| cx.open_with_system(&dir)),
                                    )
                            }),
                        )
                        .layout(WIDE_FIELD)
                        .description(tr_app(cx, AppText::DataDirectoryHint)),
                    )
                    .item(
                        SettingItem::new(
                            tr_app(cx, AppText::MigrateDataDirectory),
                            SettingField::render(move |_, _, cx| {
                                let view = migrate_view.clone();
                                Button::new("migrate-data")
                                    .icon(Lucide::FolderInput)
                                    .label(tr_app(cx, AppText::ChooseFolder))
                                    .outline()
                                    .small()
                                    .loading(migrating)
                                    .disabled(migrating || cleaning)
                                    .on_click(move |_, window, cx| {
                                        update_view(&view, cx, |this, cx| {
                                            this.choose_data_folder(window, cx);
                                        });
                                    })
                            }),
                        )
                        .description(migrate_description),
                    )
                    .item(
                        SettingItem::new(
                            tr(cx, TextKey::CleanUnusedImages),
                            SettingField::render(move |_, _, cx| {
                                let view = view.clone();
                                Button::new("clean-images")
                                    .icon(Lucide::Eraser)
                                    .label(tr_app(cx, AppText::CleanNow))
                                    .outline()
                                    .small()
                                    .loading(cleaning)
                                    .disabled(migrating)
                                    .on_click(move |_, _, cx| {
                                        update_view(&view, cx, |this, cx| this.clean_images(cx));
                                    })
                            }),
                        )
                        .description(tr_app(cx, AppText::CleanUnusedImagesHint)),
                    ),
            )
    }
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let pages: Vec<SettingPage> = SettingsPage::ALL
            .into_iter()
            .map(|page| match page {
                SettingsPage::General => self.general_page(cx),
                SettingsPage::Appearance => self.appearance_page(cx),
                SettingsPage::Editor => self.editor_page(cx),
                SettingsPage::Tiles => self.tiles_page(cx),
                SettingsPage::Shortcuts => self.shortcuts_page(cx),
                SettingsPage::Integrations => integrations_page(cx),
                SettingsPage::Storage => self.storage_page(cx),
            })
            .collect();
        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                title_bar().child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(blossom_badge(cx))
                        .child(div().font_semibold().child(tr(cx, TextKey::Settings))),
                ),
            )
            .child(
                div().flex_1().min_h_0().child(
                    Settings::new("floret-settings")
                        .state(&self.settings_state)
                        .searchable(false)
                        .sidebar_width(ui_rems(210.).to_pixels(theme.font_size))
                        .pages(pages),
                ),
            )
    }
}

/// Pages whose content is not Floret's own find out about it when it is seen.
fn page_opened(page: usize, cx: &mut App) {
    if page == SettingsPage::Integrations.index() {
        Integrations::global(cx).update(cx, Integrations::look);
    }
}

// ----- Migration ---------------------------------------------------------

/// Asks before copying the data folder to `target`.
fn confirm_migration(target: PathBuf, window: &mut Window, cx: &mut App) {
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let target = target.clone();
        alert
            .title(tr(cx, TextKey::MigrateDataConfirm))
            .description(format!(
                "{}\n\n{}",
                target.display(),
                tr_app(cx, AppText::MigrateDataHint)
            ))
            .confirm()
            .button_props(
                DialogButtonProps::default()
                    .ok_text(tr_app(cx, AppText::MigrateDataDirectory))
                    .ok_variant(ButtonVariant::Primary)
                    .cancel_text(tr(cx, TextKey::Cancel)),
            )
            .on_ok(move |_, _, cx| {
                // Copies in the background; the page shows the progress and
                // the app switches folders (and reopens tiles) when done.
                let target = target.clone();
                FloretAppGlobal::state(cx).update(cx, |state, cx| {
                    state.start_data_dir_migration(target, cx);
                });
                true
            })
    });
}

// ----- Shortcut cheat sheet ----------------------------------------------

fn page_index(page: SettingsPage) -> SelectIndex {
    SelectIndex {
        page_ix: page.index(),
        group_ix: None,
    }
}

/// The keys of an in-app shortcut: alternatives separated by a slash, a
/// numbered series as a range (Ctrl Alt 1 to 6).
fn shortcut_keys(shortcut: &'static Shortcut, cx: &App) -> impl IntoElement + use<> {
    let muted = cx.theme().muted_foreground;
    let separator = move |text: &'static str| div().text_xs().text_color(muted).child(text);
    let row = h_flex().gap_1().items_center();
    match shortcut.keys {
        [first, .., last] if shortcut.series => {
            let os = crate::keycaps::host_os(cx);
            let last_key = crate::keycaps::key_caps(last, os).pop().unwrap_or_default();
            row.child(keystroke_caps(first, cx))
                .child(separator("–"))
                .child(key_cap(last_key, cx))
        }
        keys => keys.iter().enumerate().fold(row, |row, (index, keys)| {
            row.when(index > 0, |row| row.child(separator("/")))
                .child(keystroke_caps(keys, cx))
        }),
    }
}

// ----- Config helpers ----------------------------------------------------

fn read_config<T>(cx: &App, read: impl FnOnce(&AppConfig) -> T) -> T {
    read(FloretAppGlobal::state(cx).read(cx).config())
}

/// Applies `change` to the config and saves it.
fn update_config(cx: &mut App, change: impl FnOnce(&mut AppConfig)) {
    FloretAppGlobal::state(cx).update(cx, |state, cx| state.change_config(change, cx));
}

fn update_view(
    view: &WeakEntity<SettingsView>,
    cx: &mut App,
    update: impl FnOnce(&mut SettingsView, &mut Context<SettingsView>),
) {
    view.update(cx, update).ok();
}

pub(crate) fn switch_item(
    title: &'static str,
    get: fn(&AppConfig) -> bool,
    set: fn(&mut AppConfig, bool),
    default: bool,
) -> SettingItem {
    SettingItem::new(
        title,
        SettingField::switch(
            move |cx| read_config(cx, get),
            move |value, cx| update_config(cx, |c| set(c, value)),
        )
        .default_value(default),
    )
}

/// Where a wide field goes: under the description of its row. A long one takes
/// 60 % of the row, and beside it the field would end outside a window that is
/// narrow, or that was open while the UI scale was raised.
pub(crate) const WIDE_FIELD: Axis = Axis::Vertical;

/// A font picker row; resetting the page goes back to the system default.
fn font_item(slot: FontSlot, select: &FontSelect, loading: bool, cx: &App) -> SettingItem {
    let (title, hint) = match slot {
        FontSlot::Interface => (AppText::UiFont, AppText::UiFontHint),
        FontSlot::Editor => (AppText::EditorFont, AppText::EditorFontHint),
    };
    let select = select.clone();
    SettingItem::new(
        tr_app(cx, title),
        SettingField::render(move |_, _, cx| font_field(&select, slot, loading, cx)).on_reset(
            move |cx| read_config(cx, |c| slot.get(c).is_some()),
            move |_, cx| update_font(slot, None, cx),
        ),
    )
    .layout(WIDE_FIELD)
    .description(tr_app(cx, hint))
}

/// A number field; the setter receives values already clamped to `options`.
fn number_item(
    title: &'static str,
    options: NumberFieldOptions,
    get: fn(&AppConfig) -> f64,
    set: fn(&mut AppConfig, f64),
    default: f64,
) -> SettingItem {
    SettingItem::new(
        title,
        SettingField::number_input(
            options,
            move |cx| read_config(cx, get),
            move |value, cx| update_config(cx, |c| set(c, value)),
        )
        .default_value(default),
    )
}

/// The palette for the color of new notes.
fn default_note_color(cx: &App) -> Div {
    let target = ColorTarget::NewNotes;
    let current = target.color(cx).unwrap_or_default();
    let swatches = Swatches::new(target, current, 14., move |choice, window, cx| {
        target.choose(choice, window, cx);
    });
    v_flex()
        .child(swatches.presets(cx))
        .child(swatches.own(PRESET_COLUMNS, MAX_OWN_COLORS, cx))
}

fn whole_percent(share: f32) -> f32 {
    (share * 100.).round()
}

/// Moves `slider` to `value` when a change made elsewhere (a page reset,
/// keyboard zoom) left it behind.
fn sync_slider(slider: &Entity<SliderState>, value: f32, window: &mut Window, cx: &mut App) {
    if (slider.read(cx).value().end() - value).abs() > f32::EPSILON {
        slider.update(cx, |slider, cx| slider.set_value(value, window, cx));
    }
}

/// A slider with its value in percent beside it.
fn percent_slider(slider: &Entity<SliderState>, cx: &App) -> Div {
    let percent = slider.read(cx).value().end().round();
    h_flex()
        .w(ui_rems(240.))
        .max_w_full()
        .gap_3()
        .items_center()
        .child(div().flex_1().child(Slider::new(slider)))
        .child(
            div()
                .debug_selector(|| "percent".into())
                .w(ui_rems(44.))
                .text_sm()
                .text_right()
                .child(format!("{percent}%")),
        )
}

const fn theme_value(theme: ThemePreference) -> &'static str {
    match theme {
        ThemePreference::System => "system",
        ThemePreference::Light => "light",
        ThemePreference::Dark => "dark",
    }
}

const fn view_mode_value(mode: ViewMode) -> &'static str {
    match mode {
        ViewMode::Edit => "edit",
        ViewMode::Split => "split",
        ViewMode::Preview => "preview",
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{TestAppContext, px};

    use super::*;
    use crate::test_app::{TestApp, bounds, resize};

    /// The UI scale is set in this very window, which keeps its size while the
    /// controls in it grow.
    #[gpui_kit::test]
    fn sliders_and_font_pickers_stay_in_the_window(cx: &mut TestAppContext) {
        let app = TestApp::start(&["existing"], cx);
        for (page, selectors) in [
            (SettingsPage::Appearance, &["percent", "font-reset"][..]),
            (SettingsPage::Tiles, &["percent"][..]),
        ] {
            cx.update(|cx| open_settings_window_at(page, cx));
            cx.run_until_parked();
            let window = app
                .state
                .read_with(cx, |state, _| state.windows.settings_window)
                .expect("the settings opened");
            for scale in [1., 1.25, 1.5, 2.] {
                app.zoom(scale, cx);
                for width in [px(620.), px(700.), px(820.)] {
                    // High enough to draw every row.
                    resize(window, size(width, px(3000.)), cx);
                    for selector in selectors {
                        let last = bounds(window, selector, cx).expect("drawn");
                        assert!(
                            last.right() < width,
                            "{selector} at {scale}: {last:?} in {width:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn dropdown_values_are_distinct() {
        let themes: Vec<_> = ThemePreference::ALL.map(theme_value).into();
        let modes: Vec<_> = ViewMode::ALL.map(view_mode_value).into();
        for values in [themes, modes] {
            let mut sorted = values.clone();
            sorted.sort_unstable();
            sorted.dedup();
            assert_eq!(sorted.len(), values.len());
        }
        // "system" must not parse as a shipped locale.
        assert_eq!(Locale::from_tag(SYSTEM_LOCALE), None);
    }

    #[test]
    fn pages_are_indexed_in_sidebar_order() {
        for (index, page) in SettingsPage::ALL.into_iter().enumerate() {
            assert_eq!(page.index(), index);
        }
        assert_eq!(page_index(SettingsPage::Shortcuts).page_ix, 4);
    }

    #[test]
    fn shares_are_shown_in_whole_percent() {
        assert_eq!(whole_percent(0.4), 40.);
        assert_eq!(whole_percent(1.0), 100.);
        assert_eq!(whole_percent(0.85), 85.);
    }
}
