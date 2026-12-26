//! The text of a note the way windows show it: rendered Markdown in which the links to
//! other notes work.

use std::path::PathBuf;
use std::sync::Arc;

use floret_core::links::{FoundNote, LinkTarget, with_plain_links};
use floret_core::model::NoteId;
use gpui_kit::component::text::TextView;
use gpui_kit::{App, ElementId, Window};

use crate::markdown_plugins::{PreparedMarkdown, TaskToggleHandler};
use crate::state::{AppState, FloretAppGlobal};
use crate::views::note_links::{LinkPlace, follow_link};

/// The text of one note, which is only read again if something in it has changed.
pub(crate) struct NoteText {
    note_id: Option<NoteId>,
    source: Arc<str>,
    data_dir: PathBuf,
    links_version: u64,
    prepared: PreparedMarkdown,
}

impl NoteText {
    pub fn new(state: &AppState) -> Self {
        let data_dir = state.store().data_dir();
        Self {
            note_id: None,
            source: Arc::from(""),
            data_dir: data_dir.to_path_buf(),
            links_version: state.links_version(),
            prepared: PreparedMarkdown::new("", data_dir),
        }
    }

    /// Takes `markdown` for the text of `note_id`, and returns whether that shows
    /// anything new. Costs little if it does not, so it can be done for every frame.
    pub fn set(&mut self, note_id: Option<NoteId>, markdown: &str, state: &AppState) -> bool {
        let data_dir = state.store().data_dir();
        // What a title in brackets means depends on the other notes.
        let links_are_current =
            self.links_version == state.links_version() || !markdown.contains("[[");
        let is_current = self.note_id == note_id
            && *self.source == *markdown
            && self.data_dir == data_dir
            && links_are_current;
        if is_current {
            return false;
        }
        let is_link = |target: &LinkTarget| {
            note_id.is_some_and(|id| state.find_linked(target, id) != FoundNote::Nothing)
        };
        *self = Self {
            note_id,
            source: Arc::from(markdown),
            data_dir: data_dir.to_path_buf(),
            links_version: state.links_version(),
            prepared: PreparedMarkdown::new(&with_plain_links(markdown, is_link), data_dir),
        };
        true
    }

    /// [`Self::set`] with the text it has already, after something else has changed.
    pub fn refresh(&mut self, state: &AppState) -> bool {
        let source = Arc::clone(&self.source);
        self.set(self.note_id, &source, state)
    }

    /// The Markdown as it is stored, not as it is shown.
    pub fn source(&self) -> &Arc<str> {
        &self.source
    }

    /// The text as an element; see [`PreparedMarkdown::view`]. `place` is where it is
    /// shown, which decides where links lead.
    pub fn view(
        &self,
        id: impl Into<ElementId>,
        place: LinkPlace,
        on_toggle_task: Option<TaskToggleHandler>,
        window: &Window,
        cx: &App,
    ) -> TextView {
        let raw_html = FloretAppGlobal::state(cx).read(cx).config().render_raw_html;
        let source = self.note_id;
        self.prepared
            .view(id, raw_html, on_toggle_task, window, cx)
            .on_link_click(move |url, event, window, cx| {
                follow_link(url, source, place, event, window, cx);
            })
    }
}
