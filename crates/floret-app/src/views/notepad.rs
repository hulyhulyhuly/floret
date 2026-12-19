//! Quick-note windows: a small editor for jotting something down without
//! the main window (tray "New note", global shortcut, `Ctrl/Cmd+Shift+N`).
//!
//! The note is created up front and saved like any other note; the shared
//! editor pane brings auto-save, font size, indent width and image paste.
//! Closing the window or quitting flushes it and drops it again if nothing
//! was written, unless the user kept it on purpose (pinned it as a tile or
//! moved it to the main window).

use floret_core::i18n::TextKey;
use floret_core::model::NoteId;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::{Icon, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, SharedString,
    Styled as _, Subscription, WeakEntity, Window, div, size,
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
    _subscriptions: Vec<Subscription>,
}

/// Saves pending edits, then drops the note if it is still empty, so an
/// abandoned quick note leaves nothing behind. A note shown as a tile stays
/// even when empty. Runs on window close and on app quit (quitting never
/// asks windows whether they should close).
fn finish(editor: &WeakEntity<NoteEditorPane>, note_id: NoteId, cx: &mut App) {
    editor.update(cx, |editor, cx| editor.flush(cx)).ok();
    let state = FloretAppGlobal::state(cx);
    let pinned_as_tile = state
        .read(cx)
        .note(note_id)
        .is_some_and(|note| note.tile_open);
    if !pinned_as_tile {
        state.update(cx, |state, cx| state.discard_note_if_empty(note_id, cx));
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
            cx.on_app_quit(|this, cx| {
                finish(&this.editor.downgrade(), this.note_id, cx);
                async {}
            }),
        ];
        Self {
            app,
            note_id,
            editor,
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

        let tool = |id: &'static str, icon: Lucide, tooltip: &'static str| {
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
                                tool("qn-tile", Lucide::StickyNote, tr(cx, TextKey::PinAsTile))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.pin_as_tile(window, cx);
                                    })),
                            )
                            .child(
                                tool(
                                    "qn-main",
                                    Lucide::AppWindow,
                                    tr_app(cx, AppText::OpenInMainWindow),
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
            .size_full()
            .bg(palette.surface_bg)
            .text_color(palette.foreground)
            .child(header)
            .child(toolbar)
            .child(div().flex_1().min_h_0().px_1().child(self.editor.clone()))
            .into_any_element()
    }
}
