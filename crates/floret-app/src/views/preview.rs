//! The rendered Markdown pane.
//!
//! It shows whatever Markdown its host pushes with [`MarkdownPreviewPane::set_source`]
//! (the main window pushes the live editor text, so Split mode updates while
//! typing). Clicked task checkboxes are reported as
//! [`PreviewEvent::ToggleTask`]; the host decides how to apply them, e.g.
//! saving pending editor text first.

use std::sync::Arc;

use floret_core::model::NoteId;
use gpui_kit::{
    Context, Entity, EventEmitter, IntoElement, ParentElement as _, Render, Styled as _,
    Subscription, Window, div,
};

use crate::markdown_plugins::TaskToggleHandler;
use crate::state::{AppState, FloretAppGlobal};
use crate::text::{AppText, tr_app};
use crate::views::note_links::LinkPlace;
use crate::views::note_text::NoteText;
use crate::views::widgets::empty_state;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewEvent {
    ToggleTask { note_id: NoteId, task_index: usize },
}

pub struct MarkdownPreviewPane {
    app: Entity<AppState>,
    note_id: Option<NoteId>,
    text: NoteText,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<PreviewEvent> for MarkdownPreviewPane {}

impl MarkdownPreviewPane {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let app = FloretAppGlobal::state(cx);
        // Images are elsewhere once the data folder has moved, and links depend on the
        // titles of other notes.
        let subscriptions = vec![cx.observe(&app, |this, app, cx| {
            this.text.refresh(app.read(cx));
            cx.notify();
        })];
        Self {
            text: NoteText::new(app.read(cx)),
            app,
            note_id: None,
            _subscriptions: subscriptions,
        }
    }

    /// Shows `markdown` as the content of `note_id`.
    pub fn set_source(&mut self, note_id: Option<NoteId>, markdown: &str, cx: &mut Context<Self>) {
        self.note_id = note_id;
        if self.text.set(note_id, markdown, self.app.read(cx)) {
            cx.notify();
        }
    }

    /// The Markdown shown, as last pushed by [`Self::set_source`].
    pub fn source(&self) -> &str {
        self.text.source()
    }
}

impl Render for MarkdownPreviewPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(note_id) = self.note_id else {
            return div()
                .size_full()
                .child(empty_state(tr_app(cx, AppText::SelectOrCreateNote), cx));
        };
        let font_size = crate::theme::note_text_size(self.app.read(cx).config());
        let pane = cx.entity().downgrade();
        let on_toggle: TaskToggleHandler = Arc::new(move |task_index, _, cx| {
            pane.update(cx, |_, cx| {
                cx.emit(PreviewEvent::ToggleTask {
                    note_id,
                    task_index,
                });
            })
            .ok();
        });
        div().size_full().min_h_0().child(
            self.text
                .view(
                    "note-preview",
                    LinkPlace::MainWindow,
                    Some(on_toggle),
                    window,
                    cx,
                )
                .scrollable(true)
                .size_full()
                .px_5()
                .py_4()
                .text_size(font_size),
        )
    }
}
