//! The main window: note list sidebar, editor/preview workspace and status
//! bar under a custom title bar.
//!
//! Keyboard: the root carries [`MAIN_CONTEXT`]; see [`crate::actions`] for
//! the bindings and the tooltips that show them.

use std::collections::HashMap;
use std::time::Duration;

use chrono::{DateTime, Utc};
use floret_core::config::ThemePreference;
use floret_core::i18n::TextKey;
use floret_core::markdown::TaskProgress;
use floret_core::model::{Note, NoteId, ViewMode};
use floret_core::search::{SearchQuery, toggle_tag_in_query};
use gpui_kit::component::button::{Button, ButtonGroup, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    self, ActiveTheme as _, Disableable as _, Icon, IconName, ResizableState, Selectable as _,
    Sizable as _, StyledExt as _, h_flex, h_resizable, resizable_panel, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Anchor, AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Render, ScrollHandle,
    SharedString, Size, StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window,
    div, px, relative,
};

use crate::actions::{
    CloseWindow, CopyMarkdown, DeleteActiveNote, ExportMarkdown, FocusSearch, FocusTitle,
    ImportMarkdown, LinkToNote, MAIN_CONTEXT, NewNote, OpenAsTile, OpenCommandPalette,
    OpenShortcutsReference, SaveNote, SelectNextNote, SelectPreviousNote, SetEditMode,
    SetNoteColor, SetPreviewMode, SetSplitMode, ShortcutId, TogglePinNote, ToggleSidebar,
};
use crate::assets::Lucide;
use crate::library::CategoryFilter;
use crate::state::{AppEvent, AppState, FloretAppGlobal, WindowSlot};
use crate::text::{AppText, tr, tr_app, tr_app_fmt, tr_fmt};
use crate::theme::{note_palette_for, sidebar_muted, ui_rems};
use crate::views::color_palette::{ColorTarget, Swatches};
use crate::views::command_palette::{
    CommandPaletteEvent, PaletteCommand, PaletteContent, PaletteOverlay,
};
use crate::views::editor::{NoteEditorEvent, NoteEditorPane, SaveStatus};
use crate::views::history::open_version_history;
use crate::views::note_actions;
use crate::views::note_links::{LinkPlace, linked_note_items, toggle_link};
use crate::views::preview::{MarkdownPreviewPane, PreviewEvent};
use crate::views::widgets::{
    blossom_badge, color_dot, empty_state, relative_time, row_excerpt, task_progress_badge,
    title_bar, title_bar_controls, title_bar_row,
};
use crate::views::{centered_window_options, open_in_slot};

/// The smallest window at 100 % UI scale.
const MIN_SIZE: Size<f32> = Size {
    width: 640.,
    height: 420.,
};
/// How long a toast stays in the status bar.
const TOAST_DURATION: Duration = Duration::from_millis(3500);
const EXCERPT_CHARS: usize = 90;

/// Sidebar width and its drag range at 100 % UI scale.
const SIDEBAR_WIDTH: f32 = 280.;
const SIDEBAR_MIN_WIDTH: f32 = 200.;
const SIDEBAR_MAX_WIDTH: f32 = 440.;

/// `length`, laid out for a rem of `from_rem`, at a rem of `to_rem`: a
/// width the user dragged keeps its proportion to the text when the UI
/// scale changes.
fn rescale_length(length: Pixels, from_rem: Pixels, to_rem: Pixels) -> Pixels {
    if from_rem <= px(0.) {
        return length;
    }
    length * (to_rem / from_rem)
}

/// Opens the main window, or focuses it if it is already open.
pub fn open_or_focus_main_window(cx: &mut App) {
    let options = centered_window_options(1080., 720., MIN_SIZE, cx);
    open_in_slot(WindowSlot::Main, options, cx, |window, cx| {
        cx.new(|cx| MainWindow::new(window, cx))
    });
}

/// Title, excerpt and task progress of a sidebar row, recomputed only when
/// the note changes (all three parse Markdown).
struct RowText {
    updated_at: DateTime<Utc>,
    title: SharedString,
    excerpt: SharedString,
    task_progress: TaskProgress,
}

struct Toast {
    message: SharedString,
    is_error: bool,
}

/// The title override last loaded into the title field, to tell what the
/// user typed from a value that merely went stale: only the former is saved,
/// and only the latter is replaced.
#[derive(Debug, Default)]
struct LoadedTitle {
    note: Option<NoteId>,
    title: String,
}

impl LoadedTitle {
    /// The note whose title the user changed to `typed`, if they did.
    fn edited_note(&self, typed: &str) -> Option<NoteId> {
        self.note.filter(|_| typed.trim() != self.title.trim())
    }

    /// Whether the field showing `typed` must be reloaded with `stored`, the
    /// override of the active note.
    fn needs_reload(&self, active: Option<NoteId>, stored: &str, typed: &str) -> bool {
        self.note != active || (self.title != stored && self.edited_note(typed).is_none())
    }
}

/// A move through the sidebar's note list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Previous,
    Next,
}

/// The index one `step` away from `current` in `items`, stopping at either
/// end. Without a current item, or with one the list does not show (e.g.
/// filtered out by a search), the move enters the list from the near end.
/// `None` for an empty list.
fn adjacent_index<T: PartialEq>(items: &[T], current: Option<&T>, step: Step) -> Option<usize> {
    let last = items.len().checked_sub(1)?;
    let position = current.and_then(|current| items.iter().position(|item| item == current));
    Some(match (position, step) {
        (None, Step::Next) => 0,
        (None, Step::Previous) => last,
        (Some(ix), Step::Next) => (ix + 1).min(last),
        (Some(ix), Step::Previous) => ix.saturating_sub(1),
    })
}

pub struct MainWindow {
    app: Entity<AppState>,
    editor: Entity<NoteEditorPane>,
    preview: Entity<MarkdownPreviewPane>,
    search: Entity<InputState>,
    /// The state's search query when `search` last matched it.
    search_synced: String,
    title_input: Entity<InputState>,
    title: LoadedTitle,
    word_count: usize,
    row_text: HashMap<NoteId, RowText>,
    toast: Option<Toast>,
    toast_task: Option<Task<()>>,
    /// Panel sizes of the sidebar/workspace split.
    layout: Entity<ResizableState>,
    /// The rem size the sidebar width was last laid out at; when the UI
    /// scale changes the rem, the width is rescaled with it.
    layout_rem: Pixels,
    sidebar_visible: bool,
    /// Scrolls the note list to a row selected from the keyboard.
    note_list_scroll: ScrollHandle,
    /// The command palette, or the list of notes to link to, while it is open.
    palette: Option<PaletteOverlay>,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for MainWindow {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl MainWindow {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        window.set_window_title(floret_core::APP_NAME);
        let app = FloretAppGlobal::state(cx);
        let (active, search_query) = {
            let state = app.read(cx);
            (state.active_note_id(), state.search_query().to_owned())
        };
        let editor = cx.new(|cx| NoteEditorPane::new(active, window, cx));
        let preview = cx.new(MarkdownPreviewPane::new);
        let search_placeholder = tr(cx, TextKey::SearchPlaceholder);
        let search = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(search_placeholder)
                .clean_on_escape()
                // The query outlives the window (closed to the tray).
                .default_value(search_query.clone())
        });
        let title_placeholder = tr_app(cx, AppText::TitlePlaceholderHint);
        let title_input = cx.new(|cx| InputState::new(window, cx).placeholder(title_placeholder));

        let focus_handle = cx.focus_handle();
        let subscriptions = vec![
            cx.observe_in(&app, window, |this, _, window, cx| {
                this.sync_search_input(window, cx);
                cx.notify();
            }),
            // Keep MAIN_CONTEXT bindings reachable: when the focused element
            // (e.g. the editor on switching to Preview or deleting the note)
            // leaves the tree, GPUI would otherwise dispatch from the window
            // root, above MAIN_CONTEXT.
            cx.on_focus_lost(window, |this, window, cx| {
                window.focus(&this.focus_handle, cx);
            }),
            cx.observe(&crate::updates::Updates::global(cx), |_, _, cx| cx.notify()),
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() && window.focused(cx).is_none() {
                    window.focus(&this.focus_handle, cx);
                }
            }),
            // "System" theme follows the OS while the main window is open.
            cx.observe_window_appearance(window, |this, window, cx| {
                let config = this.app.read(cx).config().clone();
                crate::theme::sync_theme(&config, Some(window.appearance()), cx);
            }),
            cx.subscribe_in(&app, window, Self::on_app_event),
            cx.subscribe_in(&search, window, |this, input, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let query = input.read(cx).value();
                    this.search_synced = query.to_string();
                    this.app
                        .update(cx, |state, cx| state.set_search_query(&query, cx));
                }
            }),
            cx.subscribe_in(&title_input, window, |this, _, event, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    this.commit_title(cx);
                }
            }),
            // A title still being typed must survive closing the window and
            // quitting, neither of which blurs the field first.
            cx.on_release(|this, cx| this.commit_title(cx)),
            cx.on_app_quit(|this, cx| {
                this.commit_title(cx);
                async {}
            }),
            cx.subscribe(&editor, |this, _, event, cx| {
                if *event == NoteEditorEvent::TextChanged {
                    this.sync_text(cx);
                }
                cx.notify();
            }),
            cx.subscribe(&preview, |this, _, event, cx| match *event {
                PreviewEvent::ToggleTask {
                    note_id,
                    task_index,
                } => {
                    // Save typed text first so the toggle applies to it: the
                    // preview shows the editor text, which is then stored.
                    this.editor.update(cx, |editor, cx| editor.flush(cx));
                    let shown = this.preview.read(cx).source().to_owned();
                    this.app.update(cx, |state, cx| {
                        state.toggle_task_checkbox(note_id, task_index, shown, cx);
                    });
                }
            }),
        ];

        // Unsaved text is also flushed when the pane is released; doing it
        // here keeps the save inside the window's lifetime.
        let editor_for_close = editor.downgrade();
        window.on_window_should_close(cx, move |_, cx| {
            editor_for_close
                .update(cx, |editor, cx| editor.flush(cx))
                .ok();
            true
        });

        let initial_focus = focus_handle.clone();
        window.defer(cx, move |window, cx| {
            if window.focused(cx).is_none() {
                window.focus(&initial_focus, cx);
            }
        });

        let mut this = Self {
            app,
            editor,
            preview,
            search,
            search_synced: search_query,
            title_input,
            title: LoadedTitle::default(),
            word_count: 0,
            row_text: HashMap::new(),
            toast: None,
            toast_task: None,
            layout: cx.new(|_| ResizableState::default()),
            layout_rem: cx.theme().font_size,
            sidebar_visible: true,
            note_list_scroll: ScrollHandle::new(),
            palette: None,
            focus_handle,
            _subscriptions: subscriptions,
        };
        this.sync_title_input(window, cx);
        this.sync_text(cx);
        // What happened while starting (e.g. damaged settings) is shown in the
        // first main window; there is nowhere to show it before.
        let notices = this.app.update(cx, |state, _| state.take_startup_notices());
        if !notices.is_empty() {
            let has_errors = notices.iter().any(|(_, is_error)| *is_error);
            let messages: Vec<SharedString> =
                notices.into_iter().map(|(message, _)| message).collect();
            this.show_toast(messages.join("\n").into(), has_errors, cx);
        }
        this
    }

    fn on_app_event(
        &mut self,
        _: &Entity<AppState>,
        event: &AppEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            AppEvent::ActiveNoteChanged(id) => {
                let id = *id;
                self.editor
                    .update(cx, |editor, cx| editor.set_note(id, window, cx));
                // The field still holds the title of the previous note.
                self.commit_title(cx);
                self.sync_title_input(window, cx);
                self.sync_text(cx);
            }
            AppEvent::NotesChanged => {
                self.sync_title_input(window, cx);
                self.sync_text(cx);
            }
            AppEvent::ConfigChanged => {
                // Strings and the "Untitled" fallback follow the locale.
                self.row_text.clear();
                let search = tr(cx, TextKey::SearchPlaceholder);
                let title = tr_app(cx, AppText::TitlePlaceholderHint);
                self.search
                    .update(cx, |input, cx| input.set_placeholder(search, window, cx));
                self.title_input
                    .update(cx, |input, cx| input.set_placeholder(title, window, cx));
            }
            AppEvent::Toast { message, is_error } => {
                self.show_toast(message.clone(), *is_error, cx);
            }
            AppEvent::RequestLinkPicker(id) => {
                self.open_palette(PaletteContent::LinksOf(*id), window, cx);
            }
            AppEvent::FlushEditors
            | AppEvent::LibraryReplaced
            | AppEvent::RequestOpenTile(_)
            | AppEvent::RequestOpenQuickNote
            | AppEvent::RequestOpenSettings
            | AppEvent::RequestOpenAbout
            | AppEvent::RequestOpenMain => {}
        }
        cx.notify();
    }

    /// Pushes the editor text to the preview and refreshes the word count.
    fn sync_text(&mut self, cx: &mut Context<Self>) {
        let editor = self.editor.read(cx);
        let note_id = editor.note_id();
        let text = editor.text(cx);
        self.word_count = floret_core::markdown::word_count(&text);
        self.preview
            .update(cx, |preview, cx| preview.set_source(note_id, &text, cx));
    }

    /// Shows a search query set elsewhere (a new note clears it). The field
    /// is only touched when the state's query moved, never compared with what
    /// it shows: that may be ahead while an input method composes text.
    fn sync_search_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.app.read(cx).search_query();
        if query == self.search_synced {
            return;
        }
        self.search_synced = query.to_owned();
        let query = self.search_synced.clone();
        self.search
            .update(cx, |input, cx| input.set_value(query, window, cx));
    }

    /// Shows the active note's title override, unless the user is changing
    /// it right now.
    fn sync_title_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.app.read(cx);
        let active = state.active_note_id();
        let stored = active
            .and_then(|id| state.note(id))
            .and_then(|note| note.title_override.clone())
            .unwrap_or_default();
        let typed = self.title_input.read(cx).value();
        if !self.title.needs_reload(active, &stored, &typed) {
            return;
        }
        self.title = LoadedTitle {
            note: active,
            title: stored.clone(),
        };
        self.title_input
            .update(cx, |input, cx| input.set_value(stored, window, cx));
    }

    /// Saves the title if the user changed it. After a failure (toasted) the
    /// field keeps the typed title, and the next commit tries again.
    fn commit_title(&mut self, cx: &mut App) {
        let typed = self.title_input.read(cx).value();
        let Some(id) = self.title.edited_note(&typed) else {
            return;
        };
        let stored = self.app.update(cx, |state, cx| {
            state.note(id)?;
            state.update_note_title(id, Some(&typed), cx);
            state
                .note(id)
                .map(|note| note.title_override.clone().unwrap_or_default())
        });
        if let Some(stored) = stored
            && stored == typed.trim()
        {
            self.title.title = stored;
        }
    }

    fn show_toast(&mut self, message: SharedString, is_error: bool, cx: &mut Context<Self>) {
        self.toast = Some(Toast { message, is_error });
        self.toast_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TOAST_DURATION).await;
            this.update(cx, |this, cx| {
                this.toast = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn active_id(&self, cx: &App) -> Option<NoteId> {
        self.app.read(cx).active_note_id()
    }

    // ----- Actions -------------------------------------------------------

    fn set_mode(&mut self, mode: ViewMode, cx: &mut Context<Self>) {
        self.app
            .update(cx, |state, cx| state.set_view_mode(mode, cx));
    }

    fn on_save(&mut self, _: &SaveNote, _: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |editor, cx| editor.flush(cx));
    }

    fn on_toggle_pin(&mut self, _: &TogglePinNote, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.active_id(cx) {
            self.app
                .update(cx, |state, cx| state.toggle_note_pinned(id, cx));
        }
    }

    fn on_open_as_tile(&mut self, _: &OpenAsTile, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.active_id(cx) {
            self.editor.update(cx, |editor, cx| editor.flush(cx));
            note_actions::toggle_tile(id, cx);
        }
    }

    fn on_delete(&mut self, _: &DeleteActiveNote, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.active_id(cx) {
            note_actions::confirm_delete_note(id, window, cx);
        }
    }

    fn on_import(&mut self, _: &ImportMarkdown, window: &mut Window, cx: &mut Context<Self>) {
        note_actions::import_markdown(window, cx);
    }

    fn on_export(&mut self, _: &ExportMarkdown, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.active_id(cx) {
            // `export_note` saves every editor first.
            note_actions::export_note(id, window, cx);
        }
    }

    fn on_focus_search(&mut self, _: &FocusSearch, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_visible = true;
        self.search.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    fn on_close(&mut self, _: &CloseWindow, window: &mut Window, cx: &mut Context<Self>) {
        // What the close button does; the window-closed hook in
        // `crate::commands` then quits or stays in the tray (`close_to_tray`).
        self.editor.update(cx, |editor, cx| editor.flush(cx));
        window.remove_window();
    }

    fn on_copy(&mut self, _: &CopyMarkdown, _: &mut Window, cx: &mut Context<Self>) {
        if self.active_id(cx).is_some() {
            self.copy_active_markdown(cx);
        }
    }

    fn on_toggle_sidebar(
        &mut self,
        _: &ToggleSidebar,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sidebar_visible = !self.sidebar_visible;
        // Focus must not vanish with the search field, or the window would
        // stop receiving its shortcuts.
        if !self.sidebar_visible && self.search.read(cx).focus_handle(cx).is_focused(window) {
            window.focus(&self.focus_handle, cx);
        }
        cx.notify();
    }

    fn on_select_previous(
        &mut self,
        _: &SelectPreviousNote,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_adjacent(Step::Previous, cx);
    }

    fn on_select_next(&mut self, _: &SelectNextNote, _: &mut Window, cx: &mut Context<Self>) {
        self.select_adjacent(Step::Next, cx);
    }

    fn select_adjacent(&mut self, step: Step, cx: &mut Context<Self>) {
        let state = self.app.read(cx);
        let ids: Vec<NoteId> = state.visible_notes().map(|note| note.id).collect();
        let current = state.active_note_id();
        let Some(ix) = adjacent_index(&ids, current.as_ref(), step) else {
            return;
        };
        self.note_list_scroll.scroll_to_item(ix);
        if current != Some(ids[ix]) {
            let id = ids[ix];
            self.app
                .update(cx, |state, cx| state.set_active_note(Some(id), cx));
        }
        cx.notify();
    }

    fn on_focus_title(&mut self, _: &FocusTitle, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_id(cx).is_some() {
            self.title_input
                .update(cx, |input, cx| input.focus(window, cx));
        }
    }

    fn on_set_color(&mut self, action: &SetNoteColor, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.active_id(cx) {
            self.app
                .update(cx, |state, cx| state.set_note_color(id, action.0, cx));
        }
    }

    fn on_open_palette(
        &mut self,
        _: &OpenCommandPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_palette(PaletteContent::NotesAndCommands, window, cx);
    }

    fn on_link_to_note(&mut self, _: &LinkToNote, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.active_id(cx) {
            self.open_palette(PaletteContent::LinksOf(id), window, cx);
        }
    }

    /// Opens a palette, or closes it if it is the one that is open.
    fn open_palette(
        &mut self,
        content: PaletteContent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let was_open = self.palette.as_ref().map(|palette| palette.content(cx));
        self.close_palette(true, window, cx);
        if was_open == Some(content) {
            return;
        }
        // Flush pending edits so the palette searches the latest note text.
        self.commit_title(cx);
        self.editor.update(cx, |editor, cx| editor.flush(cx));
        self.palette = Some(PaletteOverlay::open(
            content,
            window,
            cx,
            Self::on_palette_event,
        ));
        cx.notify();
    }

    fn close_palette(&mut self, restore_focus: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(palette) = self.palette.take() {
            if restore_focus {
                palette.return_focus(&self.focus_handle, window, cx);
            }
            cx.notify();
        }
    }

    fn on_palette_event(
        &mut self,
        event: &CommandPaletteEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let content = self.palette.as_ref().map(|palette| palette.content(cx));
        match *event {
            CommandPaletteEvent::Dismiss => {
                self.close_palette(true, window, cx);
            }
            CommandPaletteEvent::SelectNote(id) => {
                if let Some(PaletteContent::LinksOf(source)) = content {
                    self.close_palette(true, window, cx);
                    toggle_link(source, id, true, cx);
                    return;
                }
                self.close_palette(false, window, cx);
                self.app
                    .update(cx, |state, cx| state.set_active_note(Some(id), cx));
                if let Some(ix) = self
                    .app
                    .read(cx)
                    .visible_notes()
                    .position(|note| note.id == id)
                {
                    self.note_list_scroll.scroll_to_item(ix);
                }
                if self.app.read(cx).view_mode() == ViewMode::Preview {
                    window.focus(&self.focus_handle, cx);
                } else {
                    self.editor
                        .update(cx, |editor, cx| editor.focus(window, cx));
                }
            }
            CommandPaletteEvent::RunCommand(command) => {
                self.close_palette(true, window, cx);
                self.run_palette_command(command, window, cx);
            }
        }
    }

    fn run_palette_command(
        &mut self,
        command: PaletteCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match command {
            PaletteCommand::NewNote => {
                self.app
                    .update(cx, |state, cx| state.create_and_select_note(cx));
                if self.app.read(cx).view_mode() != ViewMode::Preview {
                    self.editor
                        .update(cx, |editor, cx| editor.focus(window, cx));
                }
            }
            PaletteCommand::QuickNote => {
                self.request(AppEvent::RequestOpenQuickNote, cx);
            }
            PaletteCommand::ToggleTile => {
                self.on_open_as_tile(&OpenAsTile, window, cx);
            }
            PaletteCommand::TogglePin => {
                self.on_toggle_pin(&TogglePinNote, window, cx);
            }
            PaletteCommand::CopyMarkdown => {
                self.on_copy(&CopyMarkdown, window, cx);
            }
            PaletteCommand::LinkToNote => {
                self.on_link_to_note(&LinkToNote, window, cx);
            }
            PaletteCommand::CopyLink => {
                if let Some(id) = self.active_id(cx) {
                    note_actions::copy_link(id, cx);
                }
            }
            PaletteCommand::ImportMarkdown => {
                self.on_import(&ImportMarkdown, window, cx);
            }
            PaletteCommand::ExportMarkdown => {
                self.on_export(&ExportMarkdown, window, cx);
            }
            PaletteCommand::VersionHistory => {
                if let Some(id) = self.active_id(cx) {
                    open_version_history(id, window, cx);
                }
            }
            PaletteCommand::SetViewMode(mode) => {
                self.set_mode(mode, cx);
                if mode == ViewMode::Preview {
                    window.focus(&self.focus_handle, cx);
                }
            }
            PaletteCommand::ToggleSidebar => {
                self.on_toggle_sidebar(&ToggleSidebar, window, cx);
            }
            PaletteCommand::OpenSettings => {
                self.request(AppEvent::RequestOpenSettings, cx);
            }
            PaletteCommand::OpenShortcuts => {
                window.dispatch_action(Box::new(OpenShortcutsReference), cx);
            }
            PaletteCommand::CheckForUpdates => {
                crate::views::updates::check_for_updates(cx);
            }
            PaletteCommand::OpenAbout => {
                self.request(AppEvent::RequestOpenAbout, cx);
            }
            PaletteCommand::Zoom(step) => {
                self.app.update(cx, |state, cx| state.zoom(step, cx));
            }
            PaletteCommand::SetColorTheme(color_theme) => {
                self.app.update(cx, |state, cx| {
                    state.change_config(|config| config.color_theme = color_theme, cx)
                });
            }
            PaletteCommand::SetTheme(preference) => {
                let mut config = self.app.read(cx).config().clone();
                config.theme = preference;
                if self
                    .app
                    .update(cx, |state, cx| state.save_config(&config, cx))
                    && preference == ThemePreference::System
                {
                    crate::theme::sync_theme(&config, Some(window.appearance()), cx);
                }
            }
        }
    }

    /// Asks for another window; [`crate::commands`] opens it.
    fn request(&self, event: AppEvent, cx: &mut Context<Self>) {
        self.app.update(cx, |state, cx| state.request(event, cx));
    }

    fn copy_active_markdown(&mut self, cx: &mut Context<Self>) {
        let text = self.editor.read(cx).text(cx);
        note_actions::copy_text(&text, cx);
    }

    fn toggle_tag_filter(&mut self, tag: &str, cx: &mut Context<Self>) {
        let current = self.app.read(cx).search_query().to_owned();
        let next = toggle_tag_in_query(&current, tag);
        // The search field follows the state; see `sync_search_input`.
        self.app
            .update(cx, |state, cx| state.set_search_query(&next, cx));
    }

    // ----- Rendering -----------------------------------------------------

    fn render_title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let state = self.app.read(cx);
        let untitled = tr(cx, TextKey::Untitled);
        let active_title = state.active_note().map(|note| note.display_title(untitled));
        let has_note = active_title.is_some();
        let mode = state.view_mode();
        let tile_open = state
            .active_note_id()
            .is_some_and(|id| state.windows.tile_windows.contains_key(&id));
        let palette_open = self.palette.is_some();

        let mode_group = ButtonGroup::new("view-mode")
            .small()
            .compact()
            .child(
                Button::new("mode-edit")
                    .icon(Lucide::PencilLine)
                    .tooltip(ShortcutId::MainEditMode.hint(tr(cx, TextKey::ModeEdit), cx))
                    .selected(mode == ViewMode::Edit),
            )
            .child(
                Button::new("mode-split")
                    .icon(Lucide::Columns2)
                    .tooltip(ShortcutId::MainSplitMode.hint(tr(cx, TextKey::ModeSplit), cx))
                    .selected(mode == ViewMode::Split),
            )
            .child(
                Button::new("mode-preview")
                    .icon(Lucide::BookOpenText)
                    .tooltip(ShortcutId::MainPreviewMode.hint(tr(cx, TextKey::ModePreview), cx))
                    .selected(mode == ViewMode::Preview),
            )
            .on_click(cx.listener(|this, clicked: &Vec<usize>, _, cx| {
                if let Some(mode) = clicked.first().and_then(|ix| ViewMode::ALL.get(*ix)) {
                    this.set_mode(*mode, cx);
                }
            }));

        let tool = |id: &'static str, icon: Lucide, tooltip: SharedString| {
            Button::new(id).icon(icon).ghost().small().tooltip(tooltip)
        };
        let tile_label = tr(
            cx,
            if tile_open {
                TextKey::CloseTile
            } else {
                TextKey::PinAsTile
            },
        );

        title_bar().child(
            title_bar_row()
                .pr_2()
                .gap_3()
                .justify_between()
                .child(
                    h_flex()
                        .min_w_0()
                        .gap_2()
                        .items_center()
                        .child(blossom_badge(cx))
                        .child(div().font_semibold().child(floret_core::APP_NAME))
                        .when_some(active_title, |this, title| {
                            this.child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(SharedString::from(format!("· {title}"))),
                            )
                        }),
                )
                .child(
                    title_bar_controls()
                        .gap_1()
                        .child(mode_group)
                        .child(div().w(ui_rems(6.)))
                        .child(
                            tool(
                                "tb-palette",
                                Lucide::Command,
                                ShortcutId::MainCommandPalette
                                    .hint(tr_app(cx, AppText::CommandPalette), cx),
                            )
                            .selected(palette_open)
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.on_open_palette(&OpenCommandPalette, window, cx);
                                },
                            )),
                        )
                        .child(
                            tool(
                                "tb-new",
                                Lucide::SquarePen,
                                ShortcutId::NewNote.hint(tr(cx, TextKey::NewNote), cx),
                            )
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(NewNote), cx);
                            }),
                        )
                        .child(
                            tool(
                                "tb-quick",
                                Lucide::NotebookPen,
                                ShortcutId::QuickNote.hint(tr(cx, TextKey::QuickNote), cx),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.request(AppEvent::RequestOpenQuickNote, cx);
                            })),
                        )
                        .child(
                            tool(
                                "tb-tile",
                                Lucide::StickyNote,
                                ShortcutId::MainTile.hint(tile_label, cx),
                            )
                            .selected(tile_open)
                            .disabled(!has_note)
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.on_open_as_tile(&OpenAsTile, window, cx);
                                },
                            )),
                        )
                        .child(
                            tool(
                                "tb-import",
                                Lucide::Download,
                                ShortcutId::MainImport.hint(tr(cx, TextKey::ImportMarkdown), cx),
                            )
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.on_import(&ImportMarkdown, window, cx);
                                },
                            )),
                        )
                        .child(
                            tool(
                                "tb-export",
                                Lucide::Upload,
                                ShortcutId::MainExport.hint(tr(cx, TextKey::ExportMarkdown), cx),
                            )
                            .disabled(!has_note)
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.on_export(&ExportMarkdown, window, cx);
                                },
                            )),
                        )
                        .child(
                            tool(
                                "tb-settings",
                                Lucide::Settings,
                                ShortcutId::Settings.hint(tr(cx, TextKey::Settings), cx),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.request(AppEvent::RequestOpenSettings, cx);
                            })),
                        )
                        .child(
                            tool(
                                "tb-about",
                                Lucide::Info,
                                ShortcutId::About.hint(tr(cx, TextKey::SettingsAbout), cx),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.request(AppEvent::RequestOpenAbout, cx);
                            })),
                        ),
                ),
        )
    }

    fn render_sidebar(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        v_flex()
            .size_full()
            .min_h_0()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .child(
                div().flex_none().p_2().child(
                    Input::new(&self.search).small().cleanable(true).prefix(
                        Icon::new(IconName::Search)
                            .small()
                            .text_color(theme.muted_foreground),
                    ),
                ),
            )
            .child(self.render_categories(cx))
            .child(self.render_tags(cx))
            .child(div().flex_none().h(px(1.)).mx_2().bg(theme.sidebar_border))
            .child(self.render_note_list(cx))
    }

    fn render_categories(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let state = self.app.read(cx);
        let selected = state.category_filter().clone();
        let mut rows: Vec<(CategoryFilter, SharedString, Lucide)> = vec![
            (
                CategoryFilter::All,
                tr(cx, TextKey::AllNotes).into(),
                Lucide::StickyNote,
            ),
            (
                CategoryFilter::Uncategorized,
                tr(cx, TextKey::Uncategorized).into(),
                Lucide::Clipboard,
            ),
        ];
        rows.extend(state.categories().iter().map(|name| {
            (
                CategoryFilter::Named(name.as_str().to_owned()),
                SharedString::from(name.as_str().to_owned()),
                Lucide::Folder,
            )
        }));
        let counts: Vec<usize> = rows
            .iter()
            .map(|(filter, ..)| state.count_in(filter))
            .collect();
        let theme = cx.theme().clone();
        let muted = sidebar_muted(&theme);

        let header = h_flex()
            .px_3()
            .pt_2()
            .pb_1()
            .justify_between()
            .items_center()
            .child(
                div()
                    .text_xs()
                    .font_semibold()
                    .text_color(muted)
                    .child(tr(cx, TextKey::Categories)),
            )
            .child(
                Button::new("category-add")
                    .icon(Lucide::FolderPlus)
                    .ghost()
                    .xsmall()
                    .tooltip(tr(cx, TextKey::NewCategory))
                    .on_click(|_, window, cx| note_actions::prompt_new_category(window, cx)),
            );

        let list =
            rows.into_iter()
                .zip(counts)
                .enumerate()
                .map(|(ix, ((filter, label, icon), count))| {
                    let is_selected = filter == selected;
                    let named = match &filter {
                        CategoryFilter::Named(name) => Some(name.clone()),
                        _ => None,
                    };
                    let row = h_flex()
                        .id(("category", ix))
                        .mx_1()
                        .px_2()
                        .py_1()
                        .gap_2()
                        .items_center()
                        .rounded(theme.radius)
                        .cursor_pointer()
                        .text_sm()
                        .when(is_selected, |this| {
                            this.bg(theme.sidebar_accent)
                                .text_color(theme.sidebar_accent_foreground)
                        })
                        .hover(|this| this.bg(theme.list_hover))
                        .child(Icon::new(icon).small().text_color(muted))
                        .child(div().flex_1().min_w_0().truncate().child(label))
                        .child(div().text_xs().text_color(muted).child(count.to_string()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let filter = filter.clone();
                            this.app
                                .update(cx, |state, cx| state.set_category_filter(filter, cx));
                        }));
                    match named {
                        Some(name) => row
                            .context_menu(move |menu, _, cx| {
                                let rename = name.clone();
                                let delete = name.clone();
                                menu.item(
                                    PopupMenuItem::new(tr(cx, TextKey::RenameCategory))
                                        .icon(Icon::new(Lucide::Pencil))
                                        .on_click(move |_, window, cx| {
                                            note_actions::prompt_rename_category(
                                                rename.clone(),
                                                window,
                                                cx,
                                            );
                                        }),
                                )
                                .item(
                                    PopupMenuItem::new(tr(cx, TextKey::DeleteCategory))
                                        .icon(Icon::new(Lucide::Trash))
                                        .danger()
                                        .on_click(move |_, window, cx| {
                                            note_actions::confirm_delete_category(
                                                delete.clone(),
                                                window,
                                                cx,
                                            );
                                        }),
                                )
                            })
                            .into_any_element(),
                        None => row.into_any_element(),
                    }
                });

        v_flex()
            .flex_none()
            .max_h(ui_rems(220.))
            .child(header)
            .child(
                v_flex()
                    .id("category-list")
                    .pb_2()
                    .gap_0p5()
                    .overflow_y_scrollbar()
                    .children(list),
            )
    }

    /// The `#tags` written in the notes, as search filters. They cannot be
    /// added here, so while there are none the section says how to get one.
    fn render_tags(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (tags, parsed_query) = {
            let state = self.app.read(cx);
            let parsed = SearchQuery::parse(state.search_query());
            (state.tags(), parsed)
        };
        let theme = cx.theme().clone();
        let muted = sidebar_muted(&theme);

        let header = h_flex().px_3().pt_2().pb_1().items_center().child(
            div()
                .text_xs()
                .font_semibold()
                .text_color(muted)
                .child(tr_app(cx, AppText::Tags)),
        );

        let pills: Vec<_> = tags
            .into_iter()
            .enumerate()
            .map(|(ix, (tag, count))| {
                let active = parsed_query.has_tag_filter(&tag);
                let label = SharedString::from(format!("#{tag}"));
                let count_label = SharedString::from(count.to_string());
                let tip: SharedString = tr_app_fmt(
                    cx,
                    if active {
                        AppText::ClearTagFilter
                    } else {
                        AppText::FilterByTag
                    },
                    &[("tag", &tag)],
                )
                .into();
                h_flex()
                    .id(("tag", ix))
                    .max_w_full()
                    .px(ui_rems(7.))
                    .py(ui_rems(2.))
                    .gap_1()
                    .items_center()
                    .rounded_full()
                    .border_1()
                    .cursor_pointer()
                    .text_xs()
                    .when(active, |this| {
                        this.bg(theme.sidebar_accent)
                            .border_color(theme.sidebar_accent_foreground.opacity(0.35))
                            .text_color(theme.sidebar_accent_foreground)
                            .font_medium()
                            .hover(|this| this.bg(theme.sidebar_accent.opacity(0.85)))
                    })
                    .when(!active, |this| {
                        this.bg(theme.secondary)
                            .border_color(theme.border)
                            .text_color(theme.secondary_foreground)
                            .hover(|this| this.bg(theme.list_hover))
                    })
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .child(div().min_w_0().truncate().child(label))
                    .child(
                        div()
                            .flex_none()
                            .text_color(if active {
                                theme.sidebar_accent_foreground.opacity(0.75)
                            } else {
                                theme.muted_foreground
                            })
                            .child(count_label),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_tag_filter(&tag, cx);
                    }))
            })
            .collect();

        let content = if pills.is_empty() {
            div()
                .debug_selector(|| "tags-hint".into())
                .px_3()
                .pb_2()
                .text_xs()
                .text_color(muted)
                .child(tr_app(cx, AppText::TagsHint))
                .into_any_element()
        } else {
            v_flex()
                .id("tag-list")
                .overflow_y_scrollbar()
                .child(
                    h_flex()
                        .w_full()
                        .px_2()
                        .pb_2()
                        .gap_1()
                        .flex_wrap()
                        .children(pills),
                )
                .into_any_element()
        };
        v_flex()
            .flex_none()
            .max_h(ui_rems(136.))
            .child(div().flex_none().h(px(1.)).mx_2().bg(theme.sidebar_border))
            .child(header)
            .child(content)
    }

    fn render_note_list(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let untitled = tr(cx, TextKey::Untitled);
        let state = self.app.read(cx);
        let active = state.active_note_id();
        let notes: Vec<Note> = state.visible_notes().cloned().collect();
        let searching = !state.search_query().trim().is_empty();
        let tiles: Vec<NoteId> = state.windows.tile_windows.keys().copied().collect();
        let theme = cx.theme().clone();
        let muted = sidebar_muted(&theme);

        if notes.is_empty() {
            let message = if searching {
                tr(cx, TextKey::NoSearchResults)
            } else {
                tr(cx, TextKey::NoNotes)
            };
            return div()
                .flex_1()
                .min_h_0()
                .child(empty_state(message, cx))
                .into_any_element();
        }

        // Keep the cache to notes that still exist.
        self.row_text
            .retain(|id, _| notes.iter().any(|note| note.id == *id));
        let rows: Vec<AnyElement> = notes
            .iter()
            .enumerate()
            .map(|(ix, note)| {
                let text = self.row_text.entry(note.id).or_insert_with(|| RowText {
                    updated_at: DateTime::<Utc>::MIN_UTC,
                    title: SharedString::default(),
                    excerpt: SharedString::default(),
                    task_progress: TaskProgress::default(),
                });
                if text.updated_at != note.updated_at || text.title.is_empty() {
                    text.updated_at = note.updated_at;
                    let title = note.display_title(untitled);
                    // Ask for enough text that stripping the title still
                    // leaves a full excerpt; the row ellipsizes the rest.
                    let excerpt = note.excerpt(EXCERPT_CHARS + title.chars().count());
                    text.excerpt = row_excerpt(&excerpt, &title).into();
                    text.title = title.into();
                    text.task_progress = note.task_progress();
                }
                let progress = text.task_progress;
                let id = note.id;
                let is_active = active == Some(id);
                let palette = note_palette_for(note.color, cx);
                h_flex()
                    .id(("note", ix))
                    .mx_1()
                    .px_2()
                    .py_2()
                    .gap_2()
                    .items_start()
                    .rounded(theme.radius)
                    .cursor_pointer()
                    .border_l_2()
                    .border_color(if is_active {
                        palette.dot
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .when(is_active, |this| this.bg(theme.list_active))
                    .hover(|this| this.bg(theme.list_hover))
                    .child(
                        div()
                            .pt(ui_rems(5.))
                            .child(color_dot(note.color, ui_rems(9.), cx)),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_sm()
                                            .font_medium()
                                            .child(text.title.clone()),
                                    )
                                    .when(progress.has_tasks(), |this| {
                                        this.child(task_progress_badge(
                                            progress, &palette, false, cx,
                                        ))
                                    })
                                    .when(note.pinned, |this| {
                                        this.child(
                                            Icon::new(Lucide::Pin).xsmall().text_color(muted),
                                        )
                                    })
                                    .when(tiles.contains(&id) || note.tile_open, |this| {
                                        this.child(
                                            div()
                                                .flex_none()
                                                .px_1()
                                                .rounded(ui_rems(4.))
                                                .text_xs()
                                                .bg(palette.header_bg)
                                                .text_color(palette.accent)
                                                .child(tr_app(cx, AppText::TileBadge)),
                                        )
                                    }),
                            )
                            .when(!text.excerpt.is_empty(), |this| {
                                this.child(
                                    div()
                                        .truncate()
                                        .text_xs()
                                        .text_color(muted)
                                        .child(text.excerpt.clone()),
                                )
                            })
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(relative_time(note.updated_at, cx)),
                            ),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.app
                            .update(cx, |state, cx| state.set_active_note(Some(id), cx));
                    }))
                    .context_menu(move |menu, window, cx| {
                        note_actions::note_menu(menu, id, window, cx)
                    })
                    .into_any_element()
            })
            .collect();

        // A scroll handle of our own (instead of `overflow_y_scrollbar`) lets
        // keyboard navigation scroll the selected row into view.
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .child(
                v_flex()
                    .id("note-list")
                    .size_full()
                    .py_1()
                    .gap_0p5()
                    .overflow_y_scroll()
                    .track_scroll(&self.note_list_scroll)
                    .children(rows),
            )
            .vertical_scrollbar(&self.note_list_scroll)
            .into_any_element()
    }

    fn render_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let state = self.app.read(cx);
        let Some(note) = state.active_note().cloned() else {
            return v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .gap_3()
                .child(
                    div()
                        .text_color(cx.theme().muted_foreground)
                        .child(tr_app(cx, AppText::SelectOrCreateNote)),
                )
                .child(
                    Button::new("empty-new")
                        .icon(Lucide::SquarePen)
                        .label(tr(cx, TextKey::NewNote))
                        .primary()
                        .on_click(|_, window, cx| window.dispatch_action(Box::new(NewNote), cx)),
                )
                .into_any_element();
        };
        let mode = state.view_mode();
        let content = match mode {
            ViewMode::Edit => div()
                .size_full()
                .child(self.editor.clone())
                .into_any_element(),
            ViewMode::Preview => div()
                .size_full()
                .child(self.preview.clone())
                .into_any_element(),
            ViewMode::Split => h_resizable("editor-split")
                .child(resizable_panel().child(self.editor.clone()))
                .child(
                    resizable_panel().child(
                        div()
                            .size_full()
                            .border_l_1()
                            .border_color(cx.theme().border)
                            .child(self.preview.clone()),
                    ),
                )
                .into_any_element(),
        };
        v_flex()
            .size_full()
            .min_w_0()
            .child(self.render_note_header(&note, window, cx))
            .child(div().flex_1().min_h_0().child(content))
            .into_any_element()
    }

    fn render_note_header(
        &self,
        note: &Note,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let id = note.id;
        let theme = cx.theme().clone();
        let tile_open = self.app.read(cx).windows.tile_windows.contains_key(&id);
        let target = ColorTarget::Note(id);
        let swatches = Swatches::new(target, note.color, 10., move |choice, window, cx| {
            target.choose(choice, window, cx);
        });
        // Two rows of dots, no higher than the title beside them. The latest of the
        // user's own colors and the button for another one go at their end.
        let colors = h_flex()
            .flex_none()
            .gap_1()
            .child(swatches.presets(cx))
            .child(swatches.own(2, 3, cx));

        h_flex()
            .flex_none()
            .px_3()
            .py_1p5()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div().flex_1().min_w(ui_rems(48.)).child(
                    Input::new(&self.title_input)
                        .appearance(false)
                        .bordered(false),
                ),
            )
            .child(colors)
            .child(
                note_actions::category_button(note, component::Size::Small, cx)
                    .max_w(relative(0.3)),
            )
            .child(
                Button::new("note-pin")
                    .icon(if note.pinned {
                        Lucide::PinOff
                    } else {
                        Lucide::Pin
                    })
                    .ghost()
                    .small()
                    .selected(note.pinned)
                    .tooltip(ShortcutId::MainPin.hint(
                        tr(
                            cx,
                            if note.pinned {
                                TextKey::Unpin
                            } else {
                                TextKey::Pin
                            },
                        ),
                        cx,
                    ))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.on_toggle_pin(&TogglePinNote, window, cx);
                    })),
            )
            .child(
                Button::new("note-tile")
                    .icon(Lucide::StickyNote)
                    .ghost()
                    .small()
                    .selected(tile_open)
                    .tooltip(ShortcutId::MainTile.hint(
                        tr(
                            cx,
                            if tile_open {
                                TextKey::CloseTile
                            } else {
                                TextKey::PinAsTile
                            },
                        ),
                        cx,
                    ))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.on_open_as_tile(&OpenAsTile, window, cx);
                    })),
            )
            .child(
                Button::new("note-copy")
                    .icon(Lucide::Clipboard)
                    .ghost()
                    .small()
                    .tooltip(ShortcutId::MainCopy.hint(tr(cx, TextKey::CopyMarkdown), cx))
                    .on_click(cx.listener(|this, _, _, cx| this.copy_active_markdown(cx))),
            )
            .child(
                Button::new("note-delete")
                    .debug_selector(|| "note-delete".into())
                    .icon(Lucide::Trash)
                    .ghost()
                    .small()
                    .tooltip(ShortcutId::MainDelete.hint(tr(cx, TextKey::DeleteNote), cx))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.on_delete(&DeleteActiveNote, window, cx);
                    })),
            )
    }

    fn render_status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let state = self.app.read(cx);
        let has_note = state.active_note_id().is_some();
        let links = state
            .active_note_id()
            .map(|id| (id, state.linked_with(id).len()))
            .filter(|(_, count)| *count > 0 || state.config().tile_links);
        let mode = state.view_mode();
        let status = self.editor.read(cx).status().clone();
        let (status_text, status_color): (SharedString, _) = match &status {
            SaveStatus::Saved => (tr(cx, TextKey::Saved).into(), theme.muted_foreground),
            SaveStatus::Unsaved => (tr(cx, TextKey::Unsaved).into(), theme.warning),
            SaveStatus::Failed(message) => (message.clone(), theme.danger),
        };

        h_flex()
            .flex_none()
            .h(ui_rems(28.))
            .px_3()
            .gap_3()
            .items_center()
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.secondary)
            .text_xs()
            .text_color(theme.muted_foreground)
            .when(has_note, |this| {
                this.child(tr_fmt(
                    cx,
                    TextKey::WordCountValue,
                    &[("count", &self.word_count)],
                ))
                .child(div().text_color(status_color).child(status_text))
                .when(status != SaveStatus::Saved, |this| {
                    this.child(
                        Button::new("status-save")
                            .icon(Lucide::Save)
                            .label(tr_app(cx, AppText::Save))
                            .ghost()
                            .xsmall()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.on_save(&SaveNote, window, cx);
                            })),
                    )
                })
            })
            .when_some(links, |this, (id, count)| {
                this.child(linked_notes_button(id, count, cx))
            })
            .child(div().flex_1())
            .when_some(self.toast.as_ref(), |this, toast| {
                let color = if toast.is_error {
                    theme.danger
                } else {
                    theme.success
                };
                this.child(
                    h_flex()
                        .id("toast")
                        .min_w_0()
                        .gap_1()
                        .items_center()
                        .px_2()
                        .rounded(theme.radius)
                        .bg(color.opacity(0.12))
                        .text_color(color)
                        .child(
                            Icon::new(if toast.is_error {
                                IconName::TriangleAlert
                            } else {
                                IconName::CircleCheck
                            })
                            .xsmall(),
                        )
                        .child(div().truncate().child(toast.message.clone()))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.toast = None;
                            cx.notify();
                        })),
                )
            })
            .children(crate::views::updates::status_bar_hint(cx))
            .child(tr(cx, TextKey::from(mode)))
    }
}

/// How many notes `id` is linked with, and a menu that leads to them.
fn linked_notes_button(id: NoteId, count: usize, cx: &App) -> impl IntoElement + use<> {
    let button = Button::new("status-links")
        .icon(Lucide::Link)
        .label(count.to_string())
        .ghost()
        .xsmall()
        .tooltip(tr_app(cx, AppText::LinkedNotes))
        .dropdown_menu_with_anchor(Anchor::BottomLeft, move |menu, _, cx| {
            let menu = linked_note_items(menu, id, LinkPlace::MainWindow, cx);
            let link = PopupMenuItem::new(tr_app(cx, AppText::LinkToNote))
                .icon(Icon::new(Lucide::Link))
                .on_click(move |_, _, cx| note_actions::request_link_picker(id, cx));
            menu.when(count > 0, PopupMenu::separator).item(link)
        });
    div()
        .debug_selector(|| "status-links".into())
        .flex_none()
        .child(button)
}

impl MainWindow {
    /// Keeps the sidebar width in proportion when the UI scale changes the
    /// rem. The panel group only clamps a dragged width into its (scaled)
    /// range, so it is resized here, after this frame has laid out and
    /// recorded the new range.
    fn rescale_layout(&mut self, rem: Pixels, window: &mut Window, cx: &mut Context<Self>) {
        // Defer the rescale until the sidebar is visible again; hidden panels
        // report size 0 and ignore `resize_panel`.
        if rem == self.layout_rem || !self.sidebar_visible {
            return;
        }
        let from_rem = std::mem::replace(&mut self.layout_rem, rem);
        let layout = self.layout.clone();
        window.defer(cx, move |window, cx| {
            layout.update(cx, |layout, cx| {
                // Read after `sync_panel_visibility` has run for this frame.
                let Some(&width) = layout.sizes().first().filter(|w| **w > px(0.)) else {
                    return;
                };
                layout.resize_panel(0, rescale_length(width, from_rem, rem), window, cx);
            });
        });
    }
}

impl Render for MainWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let rem = theme.font_size;
        self.rescale_layout(rem, window, cx);
        let sidebar_px = |px_at_100: f32| ui_rems(px_at_100).to_pixels(rem);
        let title_bar = self.render_title_bar(cx);
        let sidebar = self.render_sidebar(cx);
        let workspace = self.render_workspace(window, cx);
        let status_bar = self.render_status_bar(cx);
        v_flex()
            .relative()
            .key_context(MAIN_CONTEXT)
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .on_action(
                cx.listener(|this, _: &SetEditMode, _, cx| this.set_mode(ViewMode::Edit, cx)),
            )
            .on_action(
                cx.listener(|this, _: &SetSplitMode, _, cx| this.set_mode(ViewMode::Split, cx)),
            )
            .on_action(
                cx.listener(|this, _: &SetPreviewMode, _, cx| this.set_mode(ViewMode::Preview, cx)),
            )
            .on_action(cx.listener(Self::on_save))
            .on_action(cx.listener(Self::on_toggle_pin))
            .on_action(cx.listener(Self::on_open_as_tile))
            .on_action(cx.listener(Self::on_delete))
            .on_action(cx.listener(Self::on_import))
            .on_action(cx.listener(Self::on_export))
            .on_action(cx.listener(Self::on_focus_search))
            .on_action(cx.listener(Self::on_close))
            .on_action(cx.listener(Self::on_copy))
            .on_action(cx.listener(Self::on_toggle_sidebar))
            .on_action(cx.listener(Self::on_select_previous))
            .on_action(cx.listener(Self::on_select_next))
            .on_action(cx.listener(Self::on_focus_title))
            .on_action(cx.listener(Self::on_set_color))
            .on_action(cx.listener(Self::on_open_palette))
            .on_action(cx.listener(Self::on_link_to_note))
            .child(title_bar)
            .child(
                div().flex_1().min_h_0().child(
                    h_resizable("main-layout")
                        .with_state(&self.layout)
                        .child(
                            resizable_panel()
                                .visible(self.sidebar_visible)
                                .size(sidebar_px(SIDEBAR_WIDTH))
                                .size_range(
                                    sidebar_px(SIDEBAR_MIN_WIDTH)..sidebar_px(SIDEBAR_MAX_WIDTH),
                                )
                                .child(
                                    div()
                                        .size_full()
                                        .border_r_1()
                                        .border_color(theme.sidebar_border)
                                        .child(sidebar),
                                ),
                        )
                        .child(resizable_panel().child(workspace)),
                ),
            )
            .child(status_bar)
            .children(self.palette.as_ref().map(PaletteOverlay::element))
    }
}

#[cfg(test)]
mod tests {
    use floret_core::model::CategoryName;
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::{AnyWindowHandle, TestAppContext, size};

    use super::*;
    use crate::test_app::{TestApp, act_and_type, bounds, click, close, resize, view};

    fn focus_editor(window: AnyWindowHandle, cx: &mut TestAppContext) -> Entity<NoteEditorPane> {
        let editor = view::<MainWindow>(window, cx).read_with(cx, |main, _| main.editor.clone());
        cx.update_window(window, |_, window, cx| {
            editor.update(cx, |editor, cx| editor.focus(window, cx));
        })
        .expect("the window is open");
        editor
    }

    fn has_dialog(window: AnyWindowHandle, cx: &mut TestAppContext) -> bool {
        cx.update_window(window, |_, window, cx| window.has_active_dialog(cx))
            .expect("the window is open")
    }

    /// Picks "New Category…", the last entry of the active note's category menu.
    fn open_category_dialog(window: AnyWindowHandle, cx: &mut TestAppContext) {
        let button = bounds(window, "note-category", cx).expect("drawn");
        click(window, button.center(), cx);
        cx.simulate_keystrokes(window, "up enter");
        assert!(has_dialog(window, cx));
    }

    #[test]
    fn only_a_title_the_user_changed_counts_as_edited() {
        let note = NoteId::new();
        let loaded = LoadedTitle {
            note: Some(note),
            title: "Plan".to_owned(),
        };
        assert_eq!(loaded.edited_note("Plan"), None);
        assert_eq!(loaded.edited_note(" Plan "), None, "saving trims anyway");
        assert_eq!(loaded.edited_note("Plan B"), Some(note));
        assert_eq!(loaded.edited_note(""), Some(note), "cleared");
        assert_eq!(LoadedTitle::default().edited_note("x"), None, "no note");

        // Renamed elsewhere: follow, unless the user is typing.
        assert!(loaded.needs_reload(Some(note), "Renamed", "Plan"));
        assert!(!loaded.needs_reload(Some(note), "Renamed", "Plan B"));
        assert!(!loaded.needs_reload(Some(note), "Plan", "Plan B"));
        // Another note: always.
        assert!(loaded.needs_reload(Some(NoteId::new()), "Plan", "Plan B"));
        assert!(loaded.needs_reload(None, "", "Plan"));
    }

    #[gpui_kit::test]
    fn a_long_title_leaves_the_title_bar_controls_in_the_window(cx: &mut TestAppContext) {
        let app = TestApp::start(&["A title that goes on and on. ".repeat(20).trim()], cx);
        let window = app.open_main(cx);
        let controls = bounds(window, "title-bar-controls", cx).expect("drawn");
        let width = cx
            .update_window(window, |_, window, _| window.viewport_size().width)
            .expect("window");
        assert!(controls.right() <= width, "{controls:?} in {width:?}");
    }

    #[gpui_kit::test]
    fn a_long_category_leaves_the_note_actions_in_the_window(cx: &mut TestAppContext) {
        let app = TestApp::start(&["a note"], cx);
        app.state.update(cx, |state, cx| {
            let longest = "category".repeat(CategoryName::MAX_CHARS / 8);
            assert!(state.set_note_category(app.notes[0], &longest, cx));
        });
        let window = app.open_main(cx);
        for width in [px(MIN_SIZE.width), px(800.), px(1080.)] {
            resize(window, size(width, px(MIN_SIZE.height)), cx);
            let last = bounds(window, "note-delete", cx).expect("drawn");
            assert!(last.right() <= width, "{last:?} in {width:?}");
        }
    }

    #[gpui_kit::test]
    fn typing_goes_on_after_naming_a_category(cx: &mut TestAppContext) {
        let app = TestApp::start(&["milk"], cx);
        let window = app.open_main(cx);
        focus_editor(window, cx);
        cx.simulate_input(window, "warm ");
        open_category_dialog(window, cx);
        cx.simulate_input(window, "Recipes");
        cx.simulate_keystrokes(window, "enter");
        cx.simulate_input(window, "oat ");
        close(window, cx);
        assert_eq!(app.body_on_disk(app.notes[0]), "warm oat milk");
    }

    #[gpui_kit::test]
    fn the_category_dialog_closes_if_its_note_is_gone(cx: &mut TestAppContext) {
        let app = TestApp::start(&["older", "newer"], cx);
        let window = app.open_main(cx);
        open_category_dialog(window, cx);
        app.delete_elsewhere(app.notes[1], cx);
        cx.simulate_input(window, "Recipes");
        cx.simulate_keystrokes(window, "enter");
        assert!(!has_dialog(window, cx));
    }

    #[gpui_kit::test]
    fn without_tags_the_sidebar_says_how_to_get_one(cx: &mut TestAppContext) {
        let app = TestApp::start(&["plain"], cx);
        let window = app.open_main(cx);
        assert!(bounds(window, "tags-hint", cx).is_some());
        app.edit_elsewhere(app.notes[0], "now with a #tag", cx);
        assert!(bounds(window, "tags-hint", cx).is_none());
    }

    #[gpui_kit::test]
    fn a_title_being_typed_is_saved_when_another_note_is_selected(cx: &mut TestAppContext) {
        let app = TestApp::start(&["older", "newer"], cx);
        let (older, newer) = (app.notes[0], app.notes[1]);
        let window = app.open_main(cx);
        act_and_type(window, FocusTitle, "Title", cx);
        cx.dispatch_action(window, SelectNextNote);
        cx.run_until_parked();
        assert_eq!(app.title_on_disk(newer).as_deref(), Some("Title"));
        assert_eq!(app.title_on_disk(older), None);
        let main = view::<MainWindow>(window, cx);
        main.read_with(cx, |main, cx| {
            assert_eq!(main.app.read(cx).active_note_id(), Some(older));
            assert_eq!(main.title_input.read(cx).value(), "");
        });
    }

    #[gpui_kit::test]
    fn a_title_being_typed_is_saved_when_the_window_closes(cx: &mut TestAppContext) {
        let app = TestApp::start(&["note"], cx);
        let window = app.open_main(cx);
        act_and_type(window, FocusTitle, "Title", cx);
        close(window, cx);
        assert_eq!(app.title_on_disk(app.notes[0]).as_deref(), Some("Title"));
    }

    #[gpui_kit::test]
    fn a_title_being_typed_is_saved_when_the_app_quits(cx: &mut TestAppContext) {
        let app = TestApp::start(&["note"], cx);
        let window = app.open_main(cx);
        act_and_type(window, FocusTitle, "Title", cx);
        cx.quit();
        assert_eq!(app.title_on_disk(app.notes[0]).as_deref(), Some("Title"));
    }

    #[gpui_kit::test]
    fn restoring_a_version_keeps_what_was_being_typed(cx: &mut TestAppContext) {
        let app = TestApp::start(&["first"], cx);
        let note = app.notes[0];
        let window = app.open_main(cx);
        app.edit_elsewhere(note, "second", cx);
        app.edit_elsewhere(note, "third", cx);
        let editor = focus_editor(window, cx);
        cx.simulate_input(window, "typed ");
        assert_eq!(app.body_on_disk(note), "third", "not saved yet");

        let open_history = |cx: &mut TestAppContext| {
            let history = cx
                .update_window(window, |_, window, cx| {
                    open_version_history(note, window, cx)
                })
                .expect("the window is open");
            cx.run_until_parked();
            history.read_with(cx, |history, _| history.texts().to_vec())
        };
        // The dialog takes the focus, upon which the editor saves.
        assert_eq!(open_history(cx), ["third", "second", "first"]);
        cx.simulate_keystrokes(window, "down down enter");
        cx.run_until_parked();
        assert_eq!(app.body_on_disk(note), "first");
        editor.read_with(cx, |editor, cx| assert_eq!(editor.text(cx), "first"));

        let versions = open_history(cx);
        assert!(versions[0].contains("typed"), "{versions:?}");
        assert_eq!(versions[1..], ["third", "second", "first"]);
    }

    #[gpui_kit::test]
    fn the_search_field_follows_the_query(cx: &mut TestAppContext) {
        let app = TestApp::start(&["alpha", "beta"], cx);
        let window = app.open_main(cx);
        let search_of = |window, cx: &mut TestAppContext| {
            view::<MainWindow>(window, cx)
                .read_with(cx, |main, cx| main.search.read(cx).value().to_string())
        };
        let visible = |cx: &TestAppContext| {
            app.state
                .read_with(cx, |state, _| state.visible_notes().count())
        };
        act_and_type(window, FocusSearch, "alpha", cx);
        assert_eq!(visible(cx), 1);

        // The query outlives the window, so a new one must show it.
        close(window, cx);
        let window = app.open_main(cx);
        assert_eq!(search_of(window, cx), "alpha");

        // A new note clears the search so that it is visible.
        app.state.update(cx, |state, cx| {
            state.create_and_select_note(cx);
        });
        cx.run_until_parked();
        assert_eq!(search_of(window, cx), "");
        assert_eq!(visible(cx), 3);
    }

    #[test]
    fn sidebar_width_keeps_its_proportion_across_ui_scales() {
        // 280 px at 100 % (rem 16) is 420 px at 150 % (rem 24) and back.
        assert_eq!(rescale_length(px(280.), px(16.), px(24.)), px(420.));
        assert_eq!(rescale_length(px(420.), px(24.), px(16.)), px(280.));
        assert_eq!(rescale_length(px(300.), px(16.), px(16.)), px(300.));
        // A rem that was never laid out leaves the width alone.
        assert_eq!(rescale_length(px(300.), px(0.), px(16.)), px(300.));
    }

    #[test]
    fn adjacent_index_moves_one_row_and_stops_at_the_ends() {
        let rows = [10, 20, 30];
        assert_eq!(adjacent_index(&rows, Some(&20), Step::Next), Some(2));
        assert_eq!(adjacent_index(&rows, Some(&20), Step::Previous), Some(0));
        // No wrap-around.
        assert_eq!(adjacent_index(&rows, Some(&30), Step::Next), Some(2));
        assert_eq!(adjacent_index(&rows, Some(&10), Step::Previous), Some(0));
    }

    #[test]
    fn adjacent_index_enters_the_list_from_the_near_end() {
        let rows = [10, 20, 30];
        assert_eq!(adjacent_index(&rows, None, Step::Next), Some(0));
        assert_eq!(adjacent_index(&rows, None, Step::Previous), Some(2));
        // The active note is hidden by a search or category filter.
        assert_eq!(adjacent_index(&rows, Some(&99), Step::Next), Some(0));
        assert_eq!(adjacent_index(&rows, Some(&99), Step::Previous), Some(2));
        assert_eq!(adjacent_index(&[7], Some(&7), Step::Next), Some(0));
        assert_eq!(adjacent_index::<i32>(&[], None, Step::Next), None);
        assert_eq!(adjacent_index(&[], Some(&1), Step::Previous), None);
    }

    #[test]
    fn row_excerpt_drops_a_repeated_title_at_a_word_boundary() {
        assert_eq!(
            row_excerpt("Welcome to Floret Floret keeps notes", "Welcome to Floret"),
            "Floret keeps notes"
        );
        assert_eq!(row_excerpt("Groceries", "Groceries"), "");
        // Not a word boundary: "Plan" must not eat the start of "Planning".
        assert_eq!(row_excerpt("Planning ahead", "Plan"), "Planning ahead");
        assert_eq!(row_excerpt("Body text", "Other title"), "Body text");
        assert_eq!(row_excerpt("Body text", ""), "Body text");
    }
}
