//! Quick-note windows: a small editor for jotting something down without
//! the main window (tray "New note", global shortcut, `Ctrl/Cmd+Shift+N`).
//!
//! Wave 3B may restyle these; the behavior is complete: the note is created
//! up front, saved like any other, and discarded on close or quit if left
//! empty.

use floret_core::i18n::TextKey;
use floret_core::model::NoteId;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Sizable as _, StyledExt as _, TitleBar, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _,
    Subscription, WeakEntity, Window, div, px, size,
};

use crate::assets::Lucide;
use crate::state::{AppEvent, AppState, FloretAppGlobal, WindowSlot};
use crate::text::tr;
use crate::theme::note_palette_for;
use crate::views::editor::NoteEditorPane;
use crate::views::widgets::color_dot;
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
    let options = centered_window_options(420., 360., size(260., 200.), cx);
    open_in_slot(WindowSlot::QuickNote, options, cx, move |window, cx| {
        window.set_window_title(tr(cx, TextKey::QuickNote));
        cx.new(|cx| QuickNoteView::new(note_id, window, cx))
    });
}

pub struct QuickNoteView {
    app: Entity<AppState>,
    note_id: NoteId,
    editor: Entity<NoteEditorPane>,
    _quit: Subscription,
}

/// Saves pending edits, then drops the note if it is still empty, so an
/// abandoned quick note leaves nothing behind. Runs on window close and on
/// app quit (quitting never asks windows whether they should close).
fn finish(editor: &WeakEntity<NoteEditorPane>, note_id: NoteId, cx: &mut App) {
    editor.update(cx, |editor, cx| editor.flush(cx)).ok();
    let state = FloretAppGlobal::state(cx);
    state.update(cx, |state, cx| state.discard_note_if_empty(note_id, cx));
}

impl QuickNoteView {
    fn new(note_id: NoteId, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let app = FloretAppGlobal::state(cx);
        let editor = cx.new(|cx| {
            let mut pane = NoteEditorPane::new(Some(note_id), window, cx);
            pane.set_show_toolbar(false, cx);
            pane
        });
        editor.update(cx, |editor, cx| editor.focus(window, cx));
        cx.observe(&app, |_, _, cx| cx.notify()).detach();

        let editor_for_close = editor.downgrade();
        window.on_window_should_close(cx, move |_, cx| {
            finish(&editor_for_close, note_id, cx);
            true
        });
        let quit = cx.on_app_quit(|this, cx| {
            finish(&this.editor.downgrade(), this.note_id, cx);
            async {}
        });
        Self {
            app,
            note_id,
            editor,
            _quit: quit,
        }
    }

    fn open_in_main(&mut self, cx: &mut Context<Self>) {
        self.editor.update(cx, |editor, cx| editor.flush(cx));
        let note_id = self.note_id;
        self.app.update(cx, |state, cx| {
            state.set_active_note(Some(note_id), cx);
            state.request(AppEvent::RequestOpenMain, cx);
        });
    }
}

impl Render for QuickNoteView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.app.read(cx);
        let Some(note) = state.note(self.note_id) else {
            return div().size_full().into_any_element();
        };
        let palette = note_palette_for(note.color, cx);
        v_flex()
            .size_full()
            .bg(palette.surface_bg)
            .text_color(palette.foreground)
            .child(
                TitleBar::new()
                    .bg(palette.header_bg)
                    .border_color(palette.border)
                    .child(
                        h_flex()
                            .w_full()
                            .pr_2()
                            .gap_2()
                            .items_center()
                            .justify_between()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child(color_dot(note.color, px(10.), cx))
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_semibold()
                                            .text_color(palette.accent)
                                            .child(tr(cx, TextKey::QuickNote)),
                                    ),
                            )
                            .child(
                                Button::new("open-in-main")
                                    .icon(Lucide::AppWindow)
                                    .ghost()
                                    .xsmall()
                                    .tooltip(tr(cx, TextKey::TrayOpenMainWindow))
                                    .on_click(cx.listener(|this, _, _, cx| this.open_in_main(cx))),
                            ),
                    ),
            )
            .child(div().flex_1().min_h_0().child(self.editor.clone()))
            .into_any_element()
    }
}
