//! Quick-note windows: a small editor for jotting something down without
//! the main window (tray "New note", global shortcut, `Ctrl/Cmd+Shift+N`).
//!
//! The note is created up front and saved like any other note; the shared
//! editor pane brings auto-save, font size, indent width and image paste.
//! Closing the window or quitting flushes it and drops it again if nothing
//! was written, unless the user kept it on purpose (pinned it as a tile or
//! moved it to the main window).
//!
//! The one header row holds the note's color ([`color_orb`]) and category and
//! what can be done with the window. In a narrow window "Save & Close" shows
//! only its icon first, then the title is cut off, then the category: every
//! control stays in reach.
//!
//! Keyboard: the root carries [`QUICK_NOTE_CONTEXT`]; `Ctrl/Cmd+Enter`,
//! `Ctrl/Cmd+W` and Escape save and close (see [`crate::actions`]).

use floret_core::i18n::TextKey;
use floret_core::model::NoteId;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{self, Icon, Sizable as _, StyledExt as _, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, ParentElement as _, Pixels, Render, SharedString, Size, Styled as _, Subscription,
    WeakEntity, Window, div, px,
};

use crate::actions::{
    CloseWindow, CopyMarkdown, OpenAsTile, OpenInMainWindow, QUICK_NOTE_CONTEXT, SetNoteColor,
    ShortcutId,
};
use crate::assets::Lucide;
use crate::state::{AppEvent, AppState, FloretAppGlobal, WindowSlot};
use crate::text::{AppText, tr, tr_app};
use crate::theme::{note_palette_for, ui_rems};
use crate::views::color_orb::{PaletteSide, color_orb};
use crate::views::editor::NoteEditorPane;
use crate::views::note_actions;
use crate::views::widgets::{
    show_window_toast, title_bar, title_bar_controls, title_bar_row, title_bar_separator,
};
use crate::views::{
    TITLE_BAR_START_PADDING, centered_window_options, open_in_slot, rescaled_window_size,
};

/// The smallest window at 100 % UI scale.
const MIN_SIZE: Size<f32> = Size {
    width: 300.,
    height: 220.,
};
/// What the header holds at 100 % UI scale when the title and "Save & Close"
/// are spelled out next to a category of ordinary length.
const LABELED_HEADER_WIDTH: f32 = 380.;

/// Whether a window this wide spells out "Save & Close".
fn has_room_for_save_label(width: Pixels, rem: Pixels) -> bool {
    width >= px(TITLE_BAR_START_PADDING) + ui_rems(LABELED_HEADER_WIDTH).to_pixels(rem)
}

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
    let options = centered_window_options(440., 380., MIN_SIZE, cx);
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
            AppEvent::ConfigChanged => {
                window.set_window_title(tr(cx, TextKey::QuickNote));
                self.fit_min_size(window, cx);
            }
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

    /// Grows the window to the minimum at the current UI scale. The OS knows
    /// only the one the window opened with, so after zooming in the header's
    /// controls could end up out of reach.
    fn fit_min_size(&self, window: &mut Window, cx: &App) {
        let scale = self.app.read(cx).config().ui_scale;
        let min = rescaled_window_size(MIN_SIZE, scale, window, cx);
        let viewport = window.viewport_size();
        let fitted = viewport.max(&min);
        if fitted != viewport {
            window.resize(fitted);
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(note) = self.app.read(cx).note(self.note_id).cloned() else {
            return div().size_full().into_any_element();
        };
        let note_id = self.note_id;
        let palette = note_palette_for(note.color, cx);

        let tool = |id: &'static str, icon: Lucide, tooltip: SharedString| {
            Button::new(id).icon(icon).ghost().xsmall().tooltip(tooltip)
        };
        let show_save_label =
            has_room_for_save_label(window.viewport_size().width, window.rem_size());
        let color = color_orb(
            note.color,
            PaletteSide::Below,
            window,
            cx,
            move |color, _, cx| {
                let state = FloretAppGlobal::state(cx);
                state.update(cx, |state, cx| state.set_note_color(note_id, color, cx));
            },
        );

        let header = title_bar()
            .window_controls(false)
            .bg(palette.header_bg)
            .border_color(palette.border)
            .text_color(palette.foreground)
            .child(
                title_bar_row()
                    .pr_1p5()
                    .gap_2()
                    .child(
                        Icon::new(Lucide::NotebookPen)
                            .flex_none()
                            .small()
                            .text_color(palette.accent),
                    )
                    .child(
                        div()
                            .flex_1()
                            // To drag the window by, however long the category.
                            .min_w(ui_rems(28.))
                            .truncate()
                            .text_sm()
                            .font_semibold()
                            .text_color(palette.accent)
                            .child(tr(cx, TextKey::QuickNote)),
                    )
                    .child(
                        title_bar_controls()
                            .flex_shrink_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(color)
                            .child(
                                note_actions::category_button(&note, component::Size::XSmall, cx)
                                    .max_w(ui_rems(140.)),
                            )
                            .child(title_bar_separator(&palette))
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
                                tool(
                                    "qn-save-close",
                                    Lucide::Save,
                                    ShortcutId::QuickNoteClose
                                        .hint(tr_app(cx, AppText::SaveAndClose), cx),
                                )
                                .when(show_save_label, |this| {
                                    this.label(tr_app(cx, AppText::SaveAndClose))
                                })
                                .debug_selector(|| "qn-save-close".into())
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.save_and_close(window, cx);
                                    },
                                )),
                            ),
                    ),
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
            .child(div().flex_1().min_h_0().px_1().child(self.editor.clone()))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use floret_core::storage::NoteStore as _;
    use gpui_kit::base::test_support;
    use gpui_kit::{AnyWindowHandle, TestAppContext, size};

    use super::*;
    use crate::state::SAVE_RETRY_DELAY;
    use crate::test_app::{TestApp, bounds, click, close, grant_resize, resize, view};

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
    fn every_header_control_stays_in_the_window(cx: &mut TestAppContext) {
        let app = TestApp::start(&["existing"], cx);
        let (window, note) = open(&app, cx);
        app.state.update(cx, |state, cx| {
            state.set_note_category(note, &"long category ".repeat(4), cx);
        });
        for width in [px(MIN_SIZE.width), px(360.), px(440.)] {
            resize(window, size(width, px(MIN_SIZE.height)), cx);
            let category = bounds(window, "note-category", cx).expect("drawn");
            let last = bounds(window, "qn-save-close", cx).expect("drawn");
            assert!(category.right() < last.left(), "{category:?} {last:?}");
            assert!(last.right() <= width, "{last:?} in {width:?}");
        }

        // Zooming in makes room for the bigger controls.
        resize(window, size(px(MIN_SIZE.width), px(MIN_SIZE.height)), cx);
        app.zoom(2., cx);
        let asked_for = grant_resize(window, cx);
        let last = bounds(window, "qn-save-close", cx).expect("drawn");
        assert!(last.size.width > px(30.), "zoomed: {last:?}");
        assert!(last.right() <= asked_for.width, "{last:?} in {asked_for:?}");
    }

    #[test]
    fn save_and_close_is_spelled_out_only_with_room_beside_the_title() {
        let rem = px(16.);
        assert!(!has_room_for_save_label(px(MIN_SIZE.width), rem));
        assert!(has_room_for_save_label(px(480.), rem));
        // Bigger text needs a wider window.
        assert!(!has_room_for_save_label(px(480.), px(24.)));
    }

    #[gpui_kit::test]
    fn a_long_category_menu_stays_in_the_window(cx: &mut TestAppContext) {
        let app = TestApp::start(&["existing"], cx);
        app.state.update(cx, |state, cx| {
            for i in 0..14 {
                state.create_category(&format!("Category {i}"), cx);
            }
        });
        let (window, _) = open(&app, cx);
        for height in [px(MIN_SIZE.height), px(380.)] {
            resize(window, size(px(440.), height), cx);
            let button = bounds(window, "note-category", cx).expect("drawn");
            click(window, button.center(), cx);
            let menu = cx
                .update_window(window, |_, window, _| {
                    test_support::find(window, &[], &"popup-menu".into())
                })
                .expect("window")
                .expect("open")
                .bounds();
            assert!(
                menu.top() >= px(0.) && menu.bottom() <= height,
                "{menu:?} in {height:?}"
            );
            cx.simulate_keystrokes(window, "escape");
        }
    }

    #[gpui_kit::test]
    fn a_note_is_filed_under_a_category_named_on_the_spot(cx: &mut TestAppContext) {
        let app = TestApp::start(&["existing"], cx);
        let (window, note) = open(&app, cx);
        cx.simulate_input(window, "milk");
        let category = |cx: &mut TestAppContext| {
            app.state.read_with(cx, |state, _| {
                state.note(note).expect("the note").category.clone()
            })
        };
        // "New Category…" is the last entry of the menu.
        let name_category = |cx: &mut TestAppContext| {
            let button = bounds(window, "note-category", cx).expect("drawn");
            click(window, button.center(), cx);
            cx.simulate_keystrokes(window, "up enter");
        };

        // Escape leaves the dialog, not the note.
        name_category(cx);
        cx.simulate_input(window, "Recipes");
        cx.simulate_keystrokes(window, "escape");
        assert_eq!(category(cx), "");
        assert!(bounds(window, "note-category", cx).is_some(), "still open");

        name_category(cx);
        cx.simulate_input(window, "Recipes");
        cx.simulate_keystrokes(window, "enter");
        assert_eq!(category(cx), "Recipes");
        // It outlives its last note, like one created in the sidebar.
        app.state.update(cx, |state, cx| {
            state.set_note_category(note, "", cx);
            assert_eq!(state.categories()[0].as_str(), "Recipes");
        });

        // Typing goes on where it stopped.
        cx.simulate_input(window, " and eggs");
        cx.simulate_keystrokes(window, "escape");
        app.state.read_with(cx, |state, _| {
            assert!(state.windows.quick_note_windows.is_empty());
        });
        assert_eq!(app.body_on_disk(note), "milk and eggs");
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
