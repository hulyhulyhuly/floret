//! Quick-note windows: a small editor for jotting something down without
//! the main window (tray "New note", global shortcut, `Ctrl/Cmd+Shift+N`).
//!
//! The note is created up front and saved like any other note; the shared
//! editor pane brings auto-save, font size, indent width and image paste.
//! Closing the window or quitting flushes it and drops it again if nothing
//! was written, unless the user kept it on purpose (pinned it as a tile or
//! moved it to the main window).
//!
//! Keyboard: the root carries [`QUICK_NOTE_CONTEXT`]; `Ctrl/Cmd+Enter`,
//! `Ctrl/Cmd+W` and Escape save and close (see [`crate::actions`]).

use floret_core::i18n::TextKey;
use floret_core::model::NoteId;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::{Icon, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, Styled as _, Subscription, WeakEntity,
    Window, div, size,
};

use crate::actions::{
    CloseWindow, CopyMarkdown, OpenAsTile, OpenInMainWindow, QUICK_NOTE_CONTEXT, SetNoteColor,
    ShortcutId,
};
use crate::assets::Lucide;
use crate::state::{AppEvent, AppState, FloretAppGlobal, WindowSlot};
use crate::text::{AppText, tr, tr_app};
use crate::theme::{note_palette_for, ui_rems};
use crate::views::editor::NoteEditorPane;
use crate::views::note_actions;
use crate::views::widgets::{color_swatches, show_window_toast, title_bar, title_bar_controls};
use crate::views::{centered_window_options, open_in_slot};

/// Opens a quick-note window for `note_id`, or for a new note when `None`.
pub fn open_quick_note_window(note_id: Option<NoteId>, cx: &mut App) {
    let state = FloretAppGlobal::state(cx);
    let note_id = match note_id {
        Some(id) => id,
        None => match state.update(cx, |state, cx| state.create_note(Some(""), None, cx)) {
            Some(id) => id,
            None => return, // Already toasted.
        },
    };
    let options = centered_window_options(440., 380., size(300., 220.), cx);
    open_in_slot(WindowSlot::QuickNote, options, cx, move |window, cx| {
        window.set_window_title(tr(cx, TextKey::QuickNote));
        cx.new(|cx| QuickNoteView::new(note_id, window, cx))
    });
}

pub struct QuickNoteView {
    app: Entity<AppState>,
    note_id: NoteId,
    editor: Entity<NoteEditorPane>,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for QuickNoteView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// Saves pending edits, then drops the note if it is still empty, so an
/// abandoned quick note leaves nothing behind. A note shown as a tile stays
/// even when empty, and so does one whose text could not be saved yet. Runs on
/// window close and on app quit (quitting never asks windows whether they
/// should close).
fn finish(editor: &WeakEntity<NoteEditorPane>, note_id: NoteId, cx: &mut App) {
    editor
        .update(cx, |editor, cx| {
            editor.flush(cx);
            editor.hand_over_unsaved(cx);
        })
        .ok();
    let state = FloretAppGlobal::state(cx);
    let pinned_as_tile = state
        .read(cx)
        .note(note_id)
        .is_some_and(|note| note.tile_open);
    if !pinned_as_tile {
        state.update(cx, |state, cx| state.discard_note_if_blank(note_id, cx));
    }
}

impl QuickNoteView {
    fn new(note_id: NoteId, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let app = FloretAppGlobal::state(cx);
        let editor = cx.new(|cx| {
            let mut pane = NoteEditorPane::new(Some(note_id), window, cx);
            pane.set_show_toolbar(false, cx);
            pane
        });
        // Focus once the window (and the Root around this view) is set up.
        let focus_target = editor.downgrade();
        window.defer(cx, move |window, cx| {
            focus_target
                .update(cx, |editor, cx| editor.focus(window, cx))
                .ok();
        });

        let editor_for_close = editor.downgrade();
        window.on_window_should_close(cx, move |_, cx| {
            finish(&editor_for_close, note_id, cx);
            true
        });
        let subscriptions = vec![
            cx.observe(&app, |_, _, cx| cx.notify()),
            cx.subscribe_in(&app, window, Self::on_app_event),
            // Activated through the native frame or the taskbar with nothing
            // focused: type (and use shortcuts) right away.
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() && window.focused(cx).is_none() {
                    this.editor
                        .update(cx, |editor, cx| editor.focus(window, cx));
                }
            }),
            cx.on_app_quit(|this, cx| {
                finish(&this.editor.downgrade(), this.note_id, cx);
                async {}
            }),
        ];
        Self {
            app,
            note_id,
            editor,
            focus_handle: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    fn on_app_event(
        &mut self,
        _: &Entity<AppState>,
        event: &AppEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            AppEvent::ConfigChanged => window.set_window_title(tr(cx, TextKey::QuickNote)),
            // Deleted from another window or by another process: there is
            // nothing left to show or to write to.
            AppEvent::NotesChanged if self.app.read(cx).note(self.note_id).is_none() => {
                window.remove_window();
            }
            AppEvent::Toast { message, is_error } if window.is_window_active() => {
                show_window_toast(message.clone(), *is_error, window, cx);
            }
            _ => {}
        }
    }

    /// "Save & Close": like closing the window.
    fn save_and_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        finish(&self.editor.downgrade(), self.note_id, cx);
        window.remove_window();
    }

    // The two hand-offs below open the next window directly rather than
    // through an `AppEvent`: events are delivered after this window is
    // gone, and the window lifecycle would see no window left and quit when
    // there is no tray icon.

    /// Hands the note to the main window and closes this one. The note is
    /// kept even if empty: the user chose to continue there.
    fn open_in_main(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |editor, cx| editor.flush(cx));
        let note_id = self.note_id;
        self.app
            .update(cx, |state, cx| state.set_active_note(Some(note_id), cx));
        crate::views::main_window::open_or_focus_main_window(cx);
        window.remove_window();
    }

    /// Turns the quick note into a desktop tile in this window's place and
    /// closes this window.
    fn pin_as_tile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |editor, cx| editor.flush(cx));
        let note_id = self.note_id;
        let geometry = crate::views::tile::window_geometry(window);
        self.app.update(cx, |state, cx| {
            state.update_note_geometry(note_id, geometry, cx);
        });
        crate::views::tile::open_tile_window(note_id, cx);
        window.remove_window();
    }

    // ----- Keyboard actions ----------------------------------------------

    fn on_close(&mut self, _: &CloseWindow, window: &mut Window, cx: &mut Context<Self>) {
        self.save_and_close(window, cx);
    }

    fn on_pin_as_tile(&mut self, _: &OpenAsTile, window: &mut Window, cx: &mut Context<Self>) {
        self.pin_as_tile(window, cx);
    }

    fn on_open_in_main(
        &mut self,
        _: &OpenInMainWindow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_in_main(window, cx);
    }

    fn on_copy(&mut self, _: &CopyMarkdown, _: &mut Window, cx: &mut Context<Self>) {
        let text = self.editor.read(cx).text(cx);
        note_actions::copy_markdown(&text, cx);
    }

    fn on_set_color(&mut self, action: &SetNoteColor, _: &mut Window, cx: &mut Context<Self>) {
        let note_id = self.note_id;
        self.app
            .update(cx, |state, cx| state.set_note_color(note_id, action.0, cx));
    }
}

impl Render for QuickNoteView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(note) = self.app.read(cx).note(self.note_id).cloned() else {
            return div().size_full().into_any_element();
        };
        let note_id = self.note_id;
        let palette = note_palette_for(note.color, cx);
        let category_label: SharedString = if note.category.is_empty() {
            tr(cx, TextKey::Uncategorized).into()
        } else {
            note.category.clone().into()
        };
        let current_category = note.category.clone();

        let tool = |id: &'static str, icon: Lucide, tooltip: SharedString| {
            Button::new(id).icon(icon).ghost().xsmall().tooltip(tooltip)
        };

        let header = title_bar()
            .window_controls(false)
            .bg(palette.header_bg)
            .border_color(palette.border)
            .text_color(palette.foreground)
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .pr_1p5()
                    .gap_2()
                    .items_center()
                    .child(
                        Icon::new(Lucide::NotebookPen)
                            .small()
                            .text_color(palette.accent),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .font_semibold()
                            .text_color(palette.accent)
                            .child(tr(cx, TextKey::QuickNote)),
                    )
                    .child(
                        title_bar_controls()
                            .gap_0p5()
                            .child(
                                tool(
                                    "qn-tile",
                                    Lucide::StickyNote,
                                    ShortcutId::QuickNoteTile.hint(tr(cx, TextKey::PinAsTile), cx),
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.pin_as_tile(window, cx);
                                    },
                                )),
                            )
                            .child(
                                tool(
                                    "qn-main",
                                    Lucide::AppWindow,
                                    ShortcutId::QuickNoteOpenMain
                                        .hint(tr_app(cx, AppText::OpenInMainWindow), cx),
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.open_in_main(window, cx);
                                    },
                                )),
                            )
                            .child(
                                Button::new("qn-save-close")
                                    .icon(Lucide::Save)
                                    .label(tr_app(cx, AppText::SaveAndClose))
                                    .tooltip(
                                        ShortcutId::QuickNoteClose
                                            .hint(tr_app(cx, AppText::SaveAndClose), cx),
                                    )
                                    .ghost()
                                    .xsmall()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.save_and_close(window, cx);
                                    })),
                            ),
                    ),
            );

        let toolbar = h_flex()
            .flex_none()
            .px_3()
            .py_1()
            .gap_2()
            .items_center()
            .justify_between()
            .bg(palette.header_bg.opacity(0.45))
            .border_b_1()
            .border_color(palette.border)
            .child(color_swatches(
                note.color,
                ui_rems(11.),
                cx,
                move |color, _, cx| {
                    let state = FloretAppGlobal::state(cx);
                    state.update(cx, |state, cx| state.set_note_color(note_id, color, cx));
                },
            ))
            .child(
                Button::new("qn-category")
                    .icon(Lucide::Tag)
                    .label(category_label)
                    .ghost()
                    .xsmall()
                    .tooltip(tr(cx, TextKey::MoveToCategory))
                    .dropdown_menu(move |menu, _, cx| {
                        note_actions::category_items(menu, note_id, &current_category, cx)
                    }),
            );

        v_flex()
            .id("quick-note")
            .key_context(QUICK_NOTE_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_close))
            .on_action(cx.listener(Self::on_pin_as_tile))
            .on_action(cx.listener(Self::on_open_in_main))
            .on_action(cx.listener(Self::on_copy))
            .on_action(cx.listener(Self::on_set_color))
            .size_full()
            .bg(palette.surface_bg)
            .text_color(palette.foreground)
            .child(header)
            .child(toolbar)
            .child(div().flex_1().min_h_0().px_1().child(self.editor.clone()))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use floret_core::storage::NoteStore as _;
    use gpui_kit::{AnyWindowHandle, TestAppContext};

    use super::*;
    use crate::state::SAVE_RETRY_DELAY;
    use crate::test_app::{TestApp, close, view};

    fn open(app: &TestApp, cx: &mut TestAppContext) -> (AnyWindowHandle, NoteId) {
        cx.update(|cx| open_quick_note_window(None, cx));
        cx.run_until_parked();
        let window = app
            .state
            .read_with(cx, |state, _| state.windows.quick_note_windows[0]);
        let note = view::<QuickNoteView>(window, cx).read_with(cx, |view, _| view.note_id);
        (window, note)
    }

    #[gpui_kit::test]
    fn a_quick_note_is_kept_only_if_something_was_written(cx: &mut TestAppContext) {
        let app = TestApp::start(&["existing"], cx);
        let (window, blank) = open(&app, cx);
        cx.dispatch_action(window, CloseWindow);
        cx.run_until_parked();
        assert!(app.other_process().load(blank).is_err(), "nothing written");

        let (window, written) = open(&app, cx);
        cx.simulate_input(window, "milk");
        cx.dispatch_action(window, CloseWindow);
        cx.run_until_parked();
        assert_eq!(app.body_on_disk(written), "milk");
    }

    #[gpui_kit::test]
    fn a_quick_note_that_cannot_be_saved_yet_is_not_discarded(cx: &mut TestAppContext) {
        let app = TestApp::start(&["existing"], cx);
        let (window, note) = open(&app, cx);
        cx.simulate_input(window, "milk");
        app.refuse_saves(true, cx);
        cx.dispatch_action(window, CloseWindow);
        cx.run_until_parked();
        app.refuse_saves(false, cx);
        app.wait(SAVE_RETRY_DELAY, cx);
        assert_eq!(app.body_on_disk(note), "milk");
    }

    #[gpui_kit::test]
    fn the_window_closes_when_its_note_is_deleted(cx: &mut TestAppContext) {
        let app = TestApp::start(&["existing"], cx);
        let main = app.open_main(cx);
        let (_, note) = open(&app, cx);
        app.delete_elsewhere(note, cx);
        app.state.read_with(cx, |state, _| {
            assert!(state.windows.quick_note_windows.is_empty());
        });
        close(main, cx);
    }
}
