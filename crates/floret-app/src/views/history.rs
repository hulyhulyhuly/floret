//! The version history dialog: the earlier texts of one note, any of which
//! can be read and brought back.

use chrono::{DateTime, Local, Utc};
use floret_core::model::{Note, NoteId};
use floret_core::storage::NoteVersion;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogButtonProps, DialogFooter};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _,
    IntoElement, KeyDownEvent, ParentElement as _, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div,
};

use crate::markdown_plugins::PreparedMarkdown;
use crate::state::{AppState, FloretAppGlobal};
use crate::text::{AppText, tr, tr_app, tr_app_fmt};
use crate::theme::{note_text_size, ui_rems};
use crate::views::widgets::{empty_state, row_excerpt};

/// The dialog's size at 100 % UI scale; a small window shrinks it.
const DIALOG_WIDTH: f32 = 760.;
const CONTENT_HEIGHT: f32 = 420.;
const LIST_WIDTH: f32 = 210.;
const EXCERPT_CHARS: usize = 80;

/// Opens the version history of `note_id` in `window`.
pub fn open_version_history(
    note_id: NoteId,
    window: &mut Window,
    cx: &mut App,
) -> Entity<HistoryView> {
    let view = cx.new(|cx| HistoryView::new(note_id, cx));
    window.open_dialog(cx, {
        let view = view.clone();
        move |dialog, window, cx| {
            let for_enter = view.clone();
            let for_click = view.clone();
            let nothing_selected = view.read(cx).selected_version().is_none();
            dialog
                .w(ui_rems(DIALOG_WIDTH).to_pixels(window.rem_size()))
                .title(tr_app(cx, AppText::VersionHistory))
                .child(view.clone())
                .button_props(DialogButtonProps::default().on_ok(move |_, window, cx| {
                    for_enter.update(cx, |view, cx| view.restore_selected(window, cx));
                    // It closes once the version is back.
                    false
                }))
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new("history-close")
                                .label(tr(cx, floret_core::i18n::TextKey::Close))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("history-restore")
                                .primary()
                                .label(tr_app(cx, AppText::RestoreVersion))
                                .disabled(nothing_selected)
                                .on_click(move |_, window, cx| {
                                    for_click
                                        .update(cx, |view, cx| view.restore_selected(window, cx));
                                }),
                        ),
                )
        }
    });
    let focus = view.read(cx).focus.clone();
    window.focus(&focus, cx);
    view
}

/// One earlier version, ready to be drawn.
struct Row {
    saved_at: DateTime<Utc>,
    time: SharedString,
    excerpt: SharedString,
}

enum Versions {
    Loading,
    Failed(SharedString),
    /// Newest first. The texts stay apart from the rows, which are drawn on
    /// every frame.
    Loaded {
        rows: Vec<Row>,
        texts: Vec<String>,
    },
}

pub struct HistoryView {
    app: Entity<AppState>,
    note_id: NoteId,
    versions: Versions,
    selected: usize,
    /// The selected version's text.
    preview: PreparedMarkdown,
    focus: FocusHandle,
    list_scroll: ScrollHandle,
}

impl HistoryView {
    fn new(note_id: NoteId, cx: &mut Context<Self>) -> Self {
        let app = FloretAppGlobal::state(cx);
        let store = app.read(cx).shared_store();
        // Reading waits for the store lock, which another process may hold.
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { store.versions(note_id) })
                .await;
            this.update(cx, |this, cx| {
                this.versions = match result {
                    Ok(versions) => loaded(versions),
                    Err(error) => Versions::Failed(
                        tr_app_fmt(cx, AppText::VersionsUnreadable, &[("error", &error)]).into(),
                    ),
                };
                this.select(0, cx);
            })
            .ok();
        })
        .detach();
        Self {
            preview: PreparedMarkdown::new("", app.read(cx).store().data_dir()),
            app,
            note_id,
            versions: Versions::Loading,
            selected: 0,
            focus: cx.focus_handle(),
            list_scroll: ScrollHandle::new(),
        }
    }

    #[cfg(test)]
    pub fn texts(&self) -> &[String] {
        match &self.versions {
            Versions::Loaded { texts, .. } => texts,
            Versions::Loading | Versions::Failed(_) => panic!("the versions are not loaded"),
        }
    }

    /// The version the preview shows, if there is any.
    fn selected_version(&self) -> Option<DateTime<Utc>> {
        match &self.versions {
            Versions::Loaded { rows, .. } => rows.get(self.selected).map(|row| row.saved_at),
            Versions::Loading | Versions::Failed(_) => None,
        }
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Versions::Loaded { texts, .. } = &self.versions
            && let Some(text) = texts.get(index)
        {
            self.selected = index;
            self.preview = PreparedMarkdown::new(text, self.app.read(cx).store().data_dir());
            self.list_scroll.scroll_to_item(index);
        }
        cx.notify();
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "up" => self.select(self.selected.saturating_sub(1), cx),
            "down" => self.select(self.selected + 1, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    /// Brings the selected version back and closes the dialog. If that fails
    /// the dialog stays, and the state reports the error.
    fn restore_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(saved_at) = self.selected_version() else {
            return;
        };
        let (app, note_id) = (self.app.clone(), self.note_id);
        // Text typed but not saved becomes a version of its own that way,
        // instead of replacing the restored text with its next save.
        app.update(cx, |state, cx| state.request_flush(cx));
        // Deferred work runs once the editors have saved.
        window.defer(cx, move |window, cx| {
            let restored = app.update(cx, |state, cx| state.restore_version(note_id, saved_at, cx));
            if restored {
                window.close_dialog(cx);
                let time = version_time(saved_at);
                let message = tr_app_fmt(cx, AppText::VersionRestored, &[("time", &time)]);
                app.update(cx, |state, cx| state.toast(message, false, cx));
            }
        });
    }

    fn render_row(&self, index: usize, row: &Row, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let selected = index == self.selected;
        v_flex()
            .id(("version", index))
            .flex_none()
            .px_2()
            .py_1p5()
            .rounded(theme.radius)
            .cursor_pointer()
            .when(selected, |this| this.bg(theme.list_active))
            .when(!selected, |this| {
                this.hover(|this| this.bg(theme.list_hover))
            })
            .child(div().truncate().text_sm().child(row.time.clone()))
            .child(
                div()
                    .truncate()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(row.excerpt.clone()),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.select(index, cx)))
            .into_any_element()
    }
}

fn loaded(versions: Vec<NoteVersion>) -> Versions {
    let rows = versions
        .iter()
        .map(|version| {
            let note = Note::new(version.body.as_str());
            // Versions mostly share their title; what follows tells them apart.
            let title = note.display_title("");
            let excerpt = match row_excerpt(&note.excerpt(EXCERPT_CHARS), &title) {
                rest if rest.is_empty() => title,
                rest => rest,
            };
            Row {
                saved_at: version.saved_at,
                time: version_time(version.saved_at).into(),
                excerpt: excerpt.into(),
            }
        })
        .collect();
    let texts = versions.into_iter().map(|version| version.body).collect();
    Versions::Loaded { rows, texts }
}

/// When a version was written, in local time and to the second: several can
/// fall into one minute.
fn version_time(saved_at: DateTime<Utc>) -> String {
    saved_at
        .with_timezone(&Local)
        .format("%Y-%m-%d %H:%M:%S")
        .to_string()
}

impl Render for HistoryView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Leave room for the dialog's title and buttons in a small window.
        let height = ui_rems(CONTENT_HEIGHT)
            .to_pixels(window.rem_size())
            .min(window.viewport_size().height * 0.6);
        // Takes the keys from the start, before there is a list to show.
        let frame = div()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .w_full()
            .h(height);
        let rows = match &self.versions {
            Versions::Loading => return frame,
            Versions::Failed(message) => return frame.child(empty_state(message.clone(), cx)),
            Versions::Loaded { rows, .. } if rows.is_empty() => {
                return frame.child(empty_state(tr_app(cx, AppText::NoEarlierVersions), cx));
            }
            Versions::Loaded { rows, .. } => rows,
        };
        let rows: Vec<AnyElement> = rows
            .iter()
            .enumerate()
            .map(|(index, row)| self.render_row(index, row, cx))
            .collect();
        let config = self.app.read(cx).config();
        let theme = cx.theme();
        let preview = self
            .preview
            .view(
                ("version-text", self.selected),
                config.render_raw_html,
                None,
                window,
                cx,
            )
            .scrollable(true)
            .size_full()
            .px_4()
            .py_3()
            .text_size(note_text_size(config));
        frame.child(
            h_flex()
                .size_full()
                .items_stretch()
                .gap_3()
                .child(
                    div()
                        .relative()
                        .flex_none()
                        .w(ui_rems(LIST_WIDTH))
                        .h_full()
                        .child(
                            v_flex()
                                .id("version-list")
                                .size_full()
                                .gap_0p5()
                                .overflow_y_scroll()
                                .track_scroll(&self.list_scroll)
                                .children(rows),
                        )
                        .vertical_scrollbar(&self.list_scroll),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .rounded(theme.radius)
                        .border_1()
                        .border_color(theme.border)
                        .child(preview),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{AnyWindowHandle, TestAppContext};

    use super::*;
    use crate::test_app::TestApp;

    fn open(note: NoteId, window: AnyWindowHandle, cx: &mut TestAppContext) -> Entity<HistoryView> {
        let history = cx
            .update_window(window, |_, window, cx| {
                open_version_history(note, window, cx)
            })
            .expect("the window is open");
        cx.run_until_parked();
        history
    }

    fn is_open(window: AnyWindowHandle, cx: &mut TestAppContext) -> bool {
        cx.update_window(window, |_, window, cx| window.has_active_dialog(cx))
            .expect("the window is open")
    }

    #[test]
    fn rows_show_what_tells_versions_apart() {
        let version = |body: &str| NoteVersion {
            saved_at: Utc::now(),
            body: body.to_owned(),
        };
        let Versions::Loaded { rows, .. } =
            loaded(vec![version("# Plan\n\nBuy paint"), version("# Plan")])
        else {
            panic!("loaded");
        };
        assert_eq!(rows[0].excerpt, "Buy paint");
        assert_eq!(rows[1].excerpt, "Plan", "nothing else to show");
    }

    #[gpui_kit::test]
    fn a_failed_restore_leaves_the_dialog_open(cx: &mut TestAppContext) {
        let app = TestApp::start(&["first"], cx);
        let note = app.notes[0];
        let window = app.open_main(cx);
        app.edit_elsewhere(note, "second", cx);
        open(note, window, cx);
        app.refuse_saves(true, cx);
        cx.simulate_keystrokes(window, "enter");
        cx.run_until_parked();
        assert!(is_open(window, cx));
        assert_eq!(app.body_on_disk(note), "second");
        app.refuse_saves(false, cx);
        cx.simulate_keystrokes(window, "enter");
        cx.run_until_parked();
        assert!(!is_open(window, cx));
        assert_eq!(app.body_on_disk(note), "first");
    }

    #[gpui_kit::test]
    fn a_note_without_history_has_nothing_to_restore(cx: &mut TestAppContext) {
        let app = TestApp::start(&["only"], cx);
        let window = app.open_main(cx);
        let history = open(app.notes[0], window, cx);
        assert!(history.read_with(cx, |history, _| history.texts().is_empty()));
        history.read_with(cx, |history, _| {
            assert_eq!(history.selected_version(), None);
        });
        cx.simulate_keystrokes(window, "down enter");
        cx.run_until_parked();
        assert_eq!(app.body_on_disk(app.notes[0]), "only");
    }
}
