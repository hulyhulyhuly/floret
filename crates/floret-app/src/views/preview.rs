//! The rendered Markdown pane.
//!
//! It shows whatever Markdown its host pushes with [`MarkdownPreviewPane::set_source`]
//! (the main window pushes the live editor text, so Split mode updates while
//! typing). Clicked task checkboxes are reported as
//! [`PreviewEvent::ToggleTask`]; the host decides how to apply them, e.g.
//! saving pending editor text first.

use std::path::PathBuf;
use std::sync::Arc;

use floret_core::model::NoteId;
use gpui_kit::{
    App, Context, Entity, EventEmitter, IntoElement, ParentElement as _, Render, Styled as _,
    Subscription, Window, div,
};

use crate::markdown_plugins::{PreparedMarkdown, TaskToggleHandler};
use crate::state::{AppState, FloretAppGlobal};
use crate::text::{AppText, tr_app};
use crate::views::widgets::empty_state;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewEvent {
    ToggleTask { note_id: NoteId, task_index: usize },
}

pub struct MarkdownPreviewPane {
    app: Entity<AppState>,
    note_id: Option<NoteId>,
    source: String,
    /// The data folder `prepared` resolved `images/…` against.
    prepared_dir: PathBuf,
    prepared: PreparedMarkdown,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<PreviewEvent> for MarkdownPreviewPane {}

impl MarkdownPreviewPane {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let app = FloretAppGlobal::state(cx);
        let prepared = PreparedMarkdown::new("", &data_dir(&app, cx));
        // Re-prepare when the data folder moves (image paths change with it).
        let subscriptions = vec![cx.observe(&app, |this, app, cx| {
            let dir = data_dir(&app, cx);
            if this.prepared_dir != dir {
                this.prepared_dir = dir;
                this.reprepare();
            }
            cx.notify();
        })];
        Self {
            prepared_dir: data_dir(&app, cx),
            app,
            note_id: None,
            source: String::new(),
            prepared,
            _subscriptions: subscriptions,
        }
    }

    /// Shows `markdown` as the content of `note_id`.
    pub fn set_source(&mut self, note_id: Option<NoteId>, markdown: &str, cx: &mut Context<Self>) {
        if self.note_id == note_id && self.source == markdown {
            return;
        }
        self.note_id = note_id;
        markdown.clone_into(&mut self.source);
        self.reprepare();
        cx.notify();
    }

    /// The Markdown shown, as last pushed by [`Self::set_source`].
    pub fn source(&self) -> &str {
        &self.source
    }

    fn reprepare(&mut self) {
        self.prepared = PreparedMarkdown::new(&self.source, &self.prepared_dir);
    }
}

fn data_dir(app: &Entity<AppState>, cx: &App) -> PathBuf {
    app.read(cx).store().data_dir().to_path_buf()
}

impl Render for MarkdownPreviewPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(note_id) = self.note_id else {
            return div()
                .size_full()
                .child(empty_state(tr_app(cx, AppText::SelectOrCreateNote), cx));
        };
        let config = self.app.read(cx).config();
        let raw_html = config.render_raw_html;
        let font_size = crate::theme::note_text_size(config);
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
            self.prepared
                .view("note-preview", raw_html, Some(on_toggle), window, cx)
                .scrollable(true)
                .size_full()
                .px_5()
                .py_4()
                .text_size(font_size),
        )
    }
}
