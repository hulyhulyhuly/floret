//! Application state shared by every window.
//!
//! [`AppState`] lives in an [`Entity`] stored in the [`FloretAppGlobal`]
//! global. Views read it in `render`, call its methods to change notes, and
//! observe it (`cx.observe`) to re-render or subscribe to [`AppEvent`]s for
//! one-off reactions such as toasts. Requests to open windows are events too,
//! so views never depend on each other; [`crate::commands`] routes them.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};
use floret_core::config::{AppConfig, ZoomStep, ui_scale_percent};
use floret_core::i18n::{Locale, TextKey};
use floret_core::links::{FoundNote, LinkDirection, LinkTarget, LinkedNote};
use floret_core::model::{CategoryName, Note, NoteColor, NoteGeometry, NoteId, NoteKind, ViewMode};
use floret_core::storage::{AppDirs, DeleteMode, FsNoteStore, WriterHold};
use floret_core::{CoreError, Result};
use floret_platform::window_ext::{WindowCapabilities, WindowLayer};
use gpui_kit::{
    AnyWindowHandle, App, Context, Entity, EventEmitter, Global, SharedString, Task, WindowId,
};

use crate::library::{CategoryFilter, NoteLibrary};
use crate::text::{AppText, format_template};

/// While the user edits a note, how often its text is kept as a version.
/// Frequent enough to get a thought back, rare enough that the versions reach
/// back weeks rather than minutes.
const HISTORY_INTERVAL: Duration = Duration::from_secs(10 * 60);

/// How long to wait before writing changes the store refused once more.
pub const SAVE_RETRY_DELAY: Duration = Duration::from_secs(5);

/// Something views may want to react to beyond a re-render.
#[derive(Debug, Clone, PartialEq)]
pub enum AppEvent {
    /// A note or category was created, changed or removed.
    NotesChanged,
    ActiveNoteChanged(Option<NoteId>),
    ConfigChanged,
    /// Every editor should write its unsaved text now (e.g. before the data
    /// folder is copied). Subscribers run before work deferred after the
    /// request, so `cx.defer` after [`AppState::request_flush`] sees it done.
    FlushEditors,
    /// A transient message for the user; the main window shows it.
    Toast {
        message: SharedString,
        is_error: bool,
    },
    /// The library now reads another data folder (it moved, or the setting
    /// changed). The old folder's tiles are closing; the new one's should
    /// open, which [`crate::commands`] does.
    LibraryReplaced,
    RequestOpenTile(NoteId),
    /// Let the user choose what to link this note to, in the main window.
    RequestLinkPicker(NoteId),
    RequestOpenQuickNote,
    RequestOpenSettings,
    RequestOpenAbout,
    RequestOpenMain,
}

/// What has become of a link that the user wanted to make or to take back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkChange {
    Made,
    Removed,
    /// It is still there: it is in the text of the note, where only an edit removes it.
    InText,
}

/// The global holding the app state entity.
pub struct FloretAppGlobal {
    pub state: Entity<AppState>,
}

impl Global for FloretAppGlobal {}

impl FloretAppGlobal {
    /// The state, if the app finished starting (always true inside windows).
    pub fn try_state(cx: &App) -> Option<Entity<AppState>> {
        cx.try_global::<Self>().map(|global| global.state.clone())
    }

    /// The state. Panics before startup installed it; views only run after.
    pub fn state(cx: &App) -> Entity<AppState> {
        cx.global::<Self>().state.clone()
    }
}

/// Identifies a window kind in the [`WindowRegistry`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WindowSlot {
    Main,
    Settings,
    About,
    ColorEditor,
    Tile(NoteId),
    QuickNote,
}

/// What [`WindowRegistry`] needs from a window handle. A trait so the
/// registry's rules can be unit-tested with stand-in handles: GPUI only
/// creates real ones for real windows.
pub trait RegisteredWindow: Copy {
    fn id(&self) -> WindowId;
}

impl RegisteredWindow for AnyWindowHandle {
    fn id(&self) -> WindowId {
        self.window_id()
    }
}

/// Every open window, so commands can focus instead of duplicating them.
///
/// GPUI opens windows asynchronously, so a slot is reserved with
/// [`Self::begin_open`] before the request and filled by
/// [`Self::finish_open`] once the window exists; a second request in between
/// is ignored instead of opening a duplicate.
pub struct WindowRegistry<H = AnyWindowHandle> {
    pub main_window: Option<H>,
    pub tile_windows: HashMap<NoteId, H>,
    pub quick_note_windows: Vec<H>,
    pub settings_window: Option<H>,
    pub about_window: Option<H>,
    pub color_editor_window: Option<H>,
    opening: HashSet<WindowSlot>,
}

impl<H> Default for WindowRegistry<H> {
    fn default() -> Self {
        Self {
            main_window: None,
            tile_windows: HashMap::new(),
            quick_note_windows: Vec::new(),
            settings_window: None,
            about_window: None,
            color_editor_window: None,
            opening: HashSet::new(),
        }
    }
}

impl<H: RegisteredWindow> WindowRegistry<H> {
    /// The open window in a single-instance slot ([`WindowSlot::QuickNote`]
    /// allows many and always returns `None`).
    pub fn get(&self, slot: WindowSlot) -> Option<H> {
        match slot {
            WindowSlot::Main => self.main_window,
            WindowSlot::Settings => self.settings_window,
            WindowSlot::About => self.about_window,
            WindowSlot::ColorEditor => self.color_editor_window,
            WindowSlot::Tile(id) => self.tile_windows.get(&id).copied(),
            WindowSlot::QuickNote => None,
        }
    }

    /// Reserves `slot`; `false` if that window is already open or opening.
    pub fn begin_open(&mut self, slot: WindowSlot) -> bool {
        if self.get(slot).is_some() {
            return false;
        }
        slot == WindowSlot::QuickNote || self.opening.insert(slot)
    }

    /// Records the opened window (`None` if opening failed).
    pub fn finish_open(&mut self, slot: WindowSlot, handle: Option<H>) {
        self.opening.remove(&slot);
        let Some(handle) = handle else { return };
        match slot {
            WindowSlot::Main => self.main_window = Some(handle),
            WindowSlot::Settings => self.settings_window = Some(handle),
            WindowSlot::About => self.about_window = Some(handle),
            WindowSlot::ColorEditor => self.color_editor_window = Some(handle),
            WindowSlot::Tile(id) => {
                self.tile_windows.insert(id, handle);
            }
            WindowSlot::QuickNote => self.quick_note_windows.push(handle),
        }
    }

    /// Drops a closed window; returns the slot it occupied, or `None` for a
    /// window it no longer tracks (e.g. a tile already handed to
    /// [`Self::take_tile`] for closing).
    pub fn forget(&mut self, id: WindowId) -> Option<WindowSlot> {
        fn take_if<H: RegisteredWindow>(slot: &mut Option<H>, id: WindowId) -> bool {
            if slot.is_some_and(|handle| handle.id() == id) {
                *slot = None;
                true
            } else {
                false
            }
        }
        if take_if(&mut self.main_window, id) {
            return Some(WindowSlot::Main);
        }
        if take_if(&mut self.settings_window, id) {
            return Some(WindowSlot::Settings);
        }
        if take_if(&mut self.about_window, id) {
            return Some(WindowSlot::About);
        }
        if take_if(&mut self.color_editor_window, id) {
            return Some(WindowSlot::ColorEditor);
        }
        if let Some(note_id) = self
            .tile_windows
            .iter()
            .find_map(|(note_id, handle)| (handle.id() == id).then_some(*note_id))
        {
            self.tile_windows.remove(&note_id);
            return Some(WindowSlot::Tile(note_id));
        }
        let before = self.quick_note_windows.len();
        self.quick_note_windows.retain(|handle| handle.id() != id);
        (self.quick_note_windows.len() != before).then_some(WindowSlot::QuickNote)
    }

    /// Stops tracking the tile of `note_id` and returns its window for the
    /// caller to close, so the slot is free at once (a new tile for the note
    /// may open before the old window is gone).
    pub fn take_tile(&mut self, note_id: NoteId) -> Option<H> {
        self.tile_windows.remove(&note_id)
    }

    /// [`Self::take_tile`] for every tile.
    pub fn take_tiles(&mut self) -> Vec<H> {
        self.tile_windows
            .drain()
            .map(|(_, handle)| handle)
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.main_window.is_none()
            && self.settings_window.is_none()
            && self.about_window.is_none()
            && self.color_editor_window.is_none()
            && self.tile_windows.is_empty()
            && self.quick_note_windows.is_empty()
            && self.opening.is_empty()
    }
}

/// Where a note's tile sits in the window stack.
///
/// Persisted through two existing note fields: [`NoteKind::Tile`] means
/// "pinned to the desktop" and `always_on_top` means floating above other
/// windows. The two are mutually exclusive; turning one on turns the other
/// off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TileLayer {
    #[default]
    Normal,
    AlwaysOnTop,
    Desktop,
}

impl TileLayer {
    pub fn of(note: &Note) -> Self {
        if note.kind == NoteKind::Tile {
            Self::Desktop
        } else if note.always_on_top {
            Self::AlwaysOnTop
        } else {
            Self::Normal
        }
    }

    /// The note fields encoding this layer: `(kind, always_on_top)`.
    pub const fn note_fields(self) -> (NoteKind, bool) {
        match self {
            Self::Normal => (NoteKind::Sticky, false),
            Self::AlwaysOnTop => (NoteKind::Sticky, true),
            Self::Desktop => (NoteKind::Tile, false),
        }
    }

    /// The layer after clicking the "always on top" toggle.
    pub fn toggle_on_top(self) -> Self {
        if self == Self::AlwaysOnTop {
            Self::Normal
        } else {
            Self::AlwaysOnTop
        }
    }

    /// The layer after clicking the "pin to desktop" toggle.
    pub fn toggle_desktop(self) -> Self {
        if self == Self::Desktop {
            Self::Normal
        } else {
            Self::Desktop
        }
    }

    /// The native layer to request, degraded to what the platform supports
    /// (an unsupported layer falls back to a normal window rather than
    /// failing).
    pub fn window_layer(self, capabilities: &WindowCapabilities) -> WindowLayer {
        match self {
            Self::AlwaysOnTop if capabilities.always_on_top => WindowLayer::AlwaysOnTop,
            Self::Desktop if capabilities.desktop_layer => WindowLayer::Desktop,
            _ => WindowLayer::Normal,
        }
    }
}

/// Notes, configuration and UI selection shared by every window.
pub struct AppState {
    dirs: AppDirs,
    config: AppConfig,
    locale: Locale,
    library: NoteLibrary,
    active_note_id: Option<NoteId>,
    view_mode: ViewMode,
    search_query: String,
    category_filter: CategoryFilter,
    /// Ids matching the search and category filter, in sidebar order.
    visible_note_ids: Vec<NoteId>,
    /// Where the data folder is being copied in the background; the library
    /// is read-only meanwhile (see [`Self::start_data_dir_migration`]).
    migration: Option<PathBuf>,
    /// Shared cross-process lock held on the source data folder while copying
    /// it elsewhere, keeping other processes (`floret-cli`) from writing into
    /// the folder being left behind.
    migration_hold: Option<WriterHold>,
    /// Writes the library's pending changes once the store takes them.
    pending_retry: Option<Task<()>>,
    /// Messages from the start (e.g. about a damaged settings file), and
    /// whether they are errors, for the main window to show once it exists.
    startup_notices: Vec<(SharedString, bool)>,
    pub windows: WindowRegistry,
}

impl EventEmitter<AppEvent> for AppState {}

impl AppState {
    pub fn new(dirs: AppDirs, config: AppConfig, locale: Locale, library: NoteLibrary) -> Self {
        let view_mode = config.default_view_mode;
        let active_note_id = library.notes().first().map(|note| note.id);
        let mut state = Self {
            dirs,
            config,
            locale,
            library,
            active_note_id,
            view_mode,
            search_query: String::new(),
            category_filter: CategoryFilter::All,
            visible_note_ids: Vec::new(),
            migration: None,
            migration_hold: None,
            pending_retry: None,
            startup_notices: Vec::new(),
            windows: WindowRegistry::default(),
        };
        state.refresh_visible();
        state
    }

    // ----- Reads ---------------------------------------------------------

    pub fn config(&self) -> &AppConfig {
        &self.config
    }

    /// Whether the data folder is being moved (see
    /// [`Self::start_data_dir_migration`]).
    pub fn is_migrating(&self) -> bool {
        self.migration.is_some()
    }

    /// The folder the data is being moved to, while that is in progress.
    pub fn migration_target(&self) -> Option<&Path> {
        self.migration.as_deref()
    }

    pub fn locale(&self) -> Locale {
        self.locale
    }

    pub fn store(&self) -> &FsNoteStore {
        self.library.store()
    }

    /// The store, shareable with background work (it locks internally).
    pub fn shared_store(&self) -> std::sync::Arc<FsNoteStore> {
        self.library.store().clone()
    }

    /// Every note in sidebar order.
    pub fn notes(&self) -> &[Note] {
        self.library.notes()
    }

    pub fn categories(&self) -> &[CategoryName] {
        self.library.categories()
    }

    pub fn tags(&self) -> Vec<(String, usize)> {
        self.library.tags()
    }

    pub fn note(&self, id: NoteId) -> Option<&Note> {
        self.library.note(id)
    }

    /// Every note that is linked with `id`, as seen from there.
    pub fn linked_with(&self, id: NoteId) -> &[LinkedNote] {
        self.library.linked_with(id)
    }

    /// The note that a link in the text of `source` leads to.
    pub fn find_linked(&self, target: &LinkTarget, source: NoteId) -> FoundNote {
        self.library.find_linked(target, source)
    }

    /// Changes whenever [`Self::find_linked`] may answer something else than before.
    pub fn links_version(&self) -> u64 {
        self.library.links_version()
    }

    pub fn active_note_id(&self) -> Option<NoteId> {
        self.active_note_id
    }

    pub fn active_note(&self) -> Option<&Note> {
        self.active_note_id.and_then(|id| self.note(id))
    }

    pub fn view_mode(&self) -> ViewMode {
        self.view_mode
    }

    pub fn search_query(&self) -> &str {
        &self.search_query
    }

    pub fn category_filter(&self) -> &CategoryFilter {
        &self.category_filter
    }

    /// Notes matching the search and category filter, in sidebar order.
    pub fn visible_notes(&self) -> impl Iterator<Item = &Note> {
        self.visible_note_ids.iter().filter_map(|id| self.note(*id))
    }

    /// Notes a category filter would show, ignoring the search.
    pub fn count_in(&self, filter: &CategoryFilter) -> usize {
        self.library.count(filter)
    }

    // ----- Selection -----------------------------------------------------

    pub fn set_active_note(&mut self, id: Option<NoteId>, cx: &mut Context<Self>) {
        let id = id.filter(|id| self.note(*id).is_some());
        if self.active_note_id != id {
            self.active_note_id = id;
            cx.emit(AppEvent::ActiveNoteChanged(id));
            cx.notify();
        }
    }

    pub fn set_view_mode(&mut self, mode: ViewMode, cx: &mut Context<Self>) {
        if self.view_mode != mode {
            self.view_mode = mode;
            cx.notify();
        }
    }

    pub fn set_search_query(&mut self, query: &str, cx: &mut Context<Self>) {
        if self.search_query != query {
            query.clone_into(&mut self.search_query);
            self.refresh_visible();
            cx.notify();
        }
    }

    pub fn set_category_filter(&mut self, filter: CategoryFilter, cx: &mut Context<Self>) {
        if self.category_filter != filter {
            self.category_filter = filter;
            self.refresh_visible();
            cx.notify();
        }
    }

    // ----- Notes ---------------------------------------------------------

    /// Creates an empty note. `None` arguments use the current category
    /// filter and the configured default color. Failures are toasted.
    pub fn create_note(
        &mut self,
        category: Option<&str>,
        color: Option<NoteColor>,
        cx: &mut Context<Self>,
    ) -> Option<NoteId> {
        let category = category
            .unwrap_or_else(|| self.category_filter.category_for_new_note())
            .to_owned();
        let color = color.unwrap_or(self.config.default_note_color);
        let result = self.library.create_note("", &category, color);
        let note = self.report(result, cx)?;
        self.notes_changed(cx);
        Some(note.id)
    }

    /// Creates a note in the current category, clears the search so it is
    /// visible, and selects it: the main window's "New note".
    pub fn create_and_select_note(&mut self, cx: &mut Context<Self>) -> Option<NoteId> {
        let id = self.create_note(None, None, cx)?;
        self.set_search_query("", cx);
        self.set_active_note(Some(id), cx);
        Some(id)
    }

    /// Saves an edited body. Errors are returned, not toasted: the editor
    /// shows them in its save status.
    pub fn update_note_body(
        &mut self,
        id: NoteId,
        body: &str,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        match self.library.update_body(id, body) {
            Ok(changed) => {
                if changed {
                    self.notes_changed(cx);
                }
                Ok(())
            }
            Err(error) => {
                if matches!(error, CoreError::NoteNotFound(_)) {
                    // Deleted elsewhere: let its windows and lists follow.
                    self.reload_from_disk(cx);
                }
                Err(error)
            }
        }
    }

    /// Takes over text an editor could not save and is about to let go of
    /// (it switches notes or closes). It is written as soon as the store
    /// accepts it, or handed to the next editor that opens the note.
    pub fn keep_unsaved_body(&mut self, id: NoteId, body: String, cx: &mut Context<Self>) {
        if !self.library.keep_unsaved_body(id, body) {
            return;
        }
        let untitled = self.locale.tr(TextKey::Untitled);
        let title = self
            .note(id)
            .map(|note| note.display_title(untitled))
            .unwrap_or_default();
        let message = self.text_fmt(AppText::UnsavedTextKept, &[("title", &title)]);
        self.toast(message, true, cx);
        self.schedule_pending_save(cx);
    }

    /// Unsaved text kept for `id`, now owned by the calling editor.
    pub fn take_unsaved_body(&mut self, id: NoteId) -> Option<String> {
        self.library.take_unsaved_body(id)
    }

    /// Whether a save would go ahead now. Background retries ask first: a
    /// save blocks the UI for seconds while another process keeps the data
    /// folder locked, which is fine once but not every few seconds.
    pub fn accepts_saves(&self) -> bool {
        self.library.accepts_writes()
    }

    /// Whether there is text that could not be saved yet and would be lost with
    /// the app.
    pub fn has_unsaved_text(&self) -> bool {
        self.library.has_pending()
    }

    fn save_pending(&mut self, cx: &mut Context<Self>) {
        self.pending_retry = None;
        if self.accepts_saves() && self.library.save_pending() {
            self.notes_changed(cx);
        }
        self.schedule_pending_save(cx);
    }

    fn schedule_pending_save(&mut self, cx: &mut Context<Self>) {
        if !self.library.has_pending() || self.pending_retry.is_some() {
            return;
        }
        self.pending_retry = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_RETRY_DELAY).await;
            this.update(cx, |state, cx| state.save_pending(cx)).ok();
        }));
    }

    pub fn update_note_title(&mut self, id: NoteId, title: Option<&str>, cx: &mut Context<Self>) {
        let result = self.library.update_title(id, title);
        self.apply(result, cx);
    }

    pub fn set_note_color(&mut self, id: NoteId, color: NoteColor, cx: &mut Context<Self>) {
        let result = self.library.set_color(id, color);
        self.apply(result, cx);
    }

    /// Files a note under `category` (`""` for none), which need not exist yet.
    /// Returns whether the note is filed there now. Failures are toasted, except
    /// for a note that no longer exists.
    pub fn set_note_category(
        &mut self,
        id: NoteId,
        category: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let result = self.library.set_category(id, category);
        let changed = self.report(result, cx);
        if changed == Some(true) {
            self.notes_changed(cx);
        }
        changed.is_some()
    }

    pub fn toggle_note_pinned(&mut self, id: NoteId, cx: &mut Context<Self>) {
        let result = self.library.toggle_pinned(id);
        self.apply(result, cx);
    }

    /// Records whether the note shows as a tile (so tiles reopen at launch).
    /// A tile closing after its note was deleted is not an error.
    pub fn set_note_tile_open(&mut self, id: NoteId, open: bool, cx: &mut Context<Self>) {
        if self.note(id).is_none() {
            return;
        }
        match self.library.set_tile_open(id, open) {
            // Kept by the library; nothing the user has to act on.
            Err(CoreError::DataDirBusy | CoreError::DataDirLocked(_)) => {
                self.schedule_pending_save(cx);
            }
            result => self.apply(result, cx),
        }
    }

    /// Rolls a note's desktop tile up to its header bar, or expands it again.
    pub fn set_note_shaded(&mut self, id: NoteId, shaded: bool, cx: &mut Context<Self>) {
        if self.note(id).is_none() {
            return;
        }
        let result = self.library.set_shaded(id, shaded);
        self.apply(result, cx);
    }

    /// Moves the note's tile to `layer` (floating above other windows,
    /// pinned to the desktop, or normal); see [`TileLayer`].
    pub fn set_note_layer(&mut self, id: NoteId, layer: TileLayer, cx: &mut Context<Self>) {
        let (kind, on_top) = layer.note_fields();
        let result = self.library.set_layer(id, kind, on_top);
        self.apply(result, cx);
    }

    /// Links `source` to `target`, or takes that link back.
    ///
    /// Returns what has become of it, or `None` if nothing has.
    pub fn toggle_note_link(
        &mut self,
        source: NoteId,
        target: NoteId,
        cx: &mut Context<Self>,
    ) -> Option<LinkChange> {
        let change = self.next_link_change(source, target);
        let result = match change {
            LinkChange::Made => self.library.link_notes(source, target),
            LinkChange::Removed => self.library.unlink_notes(source, target),
            LinkChange::InText => return Some(change),
        };
        if !self.report(result, cx)? {
            return None;
        }
        self.notes_changed(cx);
        let is_still_there = change == LinkChange::Removed && self.links_to(source, target);
        Some(if is_still_there {
            LinkChange::InText
        } else {
            change
        })
    }

    /// What [`Self::toggle_note_link`] would do.
    pub fn next_link_change(&self, source: NoteId, target: NoteId) -> LinkChange {
        let is_stored = self
            .note(source)
            .is_some_and(|note| note.is_linked_to(target));
        if is_stored {
            LinkChange::Removed
        } else if self.links_to(source, target) {
            LinkChange::InText
        } else {
            LinkChange::Made
        }
    }

    /// Whether `source` links to `target`, in its text or not.
    pub fn links_to(&self, source: NoteId, target: NoteId) -> bool {
        let mut linked = self.linked_with(source).iter();
        linked.any(|linked| linked.id == target && linked.direction != LinkDirection::Incoming)
    }

    /// Stores a tile's window bounds. Geometry is not shown anywhere, so
    /// observers are not woken for it. While the data folder moves it is
    /// skipped without a toast: the next move or close of the tile saves it.
    pub fn update_note_geometry(
        &mut self,
        id: NoteId,
        geometry: NoteGeometry,
        cx: &mut Context<Self>,
    ) {
        if self.is_migrating() || self.note(id).is_none() {
            return;
        }
        let result = self.library.update_geometry(id, geometry);
        self.report(result, cx);
    }

    /// Toggles the `task_index`-th task checkbox (document order) of
    /// `shown_body`, the note text the clicked view rendered.
    ///
    /// Every editor saves its unsaved text first: a dirty editor showing this
    /// note would otherwise keep its stale text and overwrite the toggle with
    /// its next save. The toggle runs once they have, and only if the note
    /// still has the body the click was made on. If saving changed it, the
    /// index may now name another task, so the click is dropped; the views
    /// re-render with the saved text.
    pub fn toggle_task_checkbox(
        &mut self,
        id: NoteId,
        task_index: usize,
        shown_body: String,
        cx: &mut Context<Self>,
    ) {
        self.request_flush(cx);
        let this = cx.weak_entity();
        // Deferred work runs after the `FlushEditors` subscribers.
        cx.defer(move |cx| {
            this.update(cx, |state, cx| {
                if state.note(id).is_some_and(|note| note.body == shown_body) {
                    let result = state.library.toggle_task(id, task_index, &shown_body);
                    state.apply(result, cx);
                } else {
                    tracing::debug!(%id, task_index, "note changed before the task toggle; click dropped");
                }
            })
            .ok();
        });
    }

    /// Gives a note the text of an earlier version and reports whether that
    /// worked. Open editors take it as an edit, so it can be undone there too.
    /// Ask them to save first ([`Self::request_flush`]).
    pub fn restore_version(
        &mut self,
        id: NoteId,
        saved_at: DateTime<Utc>,
        cx: &mut Context<Self>,
    ) -> bool {
        let result = self.library.restore_version(id, saved_at);
        let Some(changed) = self.report(result, cx) else {
            return false;
        };
        if changed {
            self.notes_changed(cx);
        }
        true
    }

    /// Moves a note to the OS trash and closes its tile.
    pub fn delete_note(&mut self, id: NoteId, cx: &mut Context<Self>) -> bool {
        let next = self.neighbor_of(id);
        if let Err(error) = self.library.delete_note(id, DeleteMode::Trash) {
            self.toast_error(AppText::DeleteFailed, &error, cx);
            return false;
        }
        close_windows_after_update(self.windows.take_tile(id).into_iter().collect(), cx);
        if self.active_note_id == Some(id) {
            self.set_active_note(next, cx);
        }
        self.notes_changed(cx);
        self.toast(self.text(AppText::NoteMovedToTrash), false, cx);
        true
    }

    /// Removes a note nobody wrote anything in (e.g. a quick note closed
    /// right away) without a trip through the trash or a toast.
    pub fn discard_note_if_blank(&mut self, id: NoteId, cx: &mut Context<Self>) {
        if self.note(id).is_none() {
            return;
        }
        let result = self.library.delete_note_if_blank(id);
        if matches!(result, Ok(true)) {
            close_windows_after_update(self.windows.take_tile(id).into_iter().collect(), cx);
        }
        self.apply(result, cx);
    }

    // ----- Categories ----------------------------------------------------

    pub fn create_category(&mut self, name: &str, cx: &mut Context<Self>) -> Option<CategoryName> {
        let result = self.library.create_category(name);
        let name = self.report(result, cx)?;
        self.notes_changed(cx);
        Some(name)
    }

    pub fn rename_category(&mut self, old: &str, new: &str, cx: &mut Context<Self>) -> bool {
        let result = self.library.rename_category(old, new);
        if self.report(result, cx).is_none() {
            return false;
        }
        if self.category_filter == CategoryFilter::Named(old.trim().to_owned()) {
            self.category_filter = CategoryFilter::Named(new.trim().to_owned());
        }
        self.notes_changed(cx);
        true
    }

    pub fn delete_category(&mut self, name: &str, cx: &mut Context<Self>) -> bool {
        let result = self.library.delete_category(name);
        if self.report(result, cx).is_none() {
            return false;
        }
        if self.category_filter == CategoryFilter::Named(name.trim().to_owned()) {
            self.category_filter = CategoryFilter::All;
        }
        self.notes_changed(cx);
        true
    }

    // ----- Files ---------------------------------------------------------

    /// Imports a Markdown/text file into the current category and selects it.
    pub fn import_markdown_file(&mut self, path: &Path, cx: &mut Context<Self>) -> Option<NoteId> {
        let category = self.category_filter.category_for_new_note().to_owned();
        let note = match self.library.import_markdown_file(path, &category) {
            Ok(note) => note,
            Err(error) => {
                self.toast_error(AppText::ImportFailed, &error, cx);
                return None;
            }
        };
        self.notes_changed(cx);
        self.set_search_query("", cx);
        self.set_active_note(Some(note.id), cx);
        let title = note.display_title(self.locale.tr(floret_core::i18n::TextKey::Untitled));
        let message = self.text_fmt(AppText::ImportedNote, &[("title", &title)]);
        self.toast(message, false, cx);
        Some(note.id)
    }

    pub fn export_markdown_file(
        &mut self,
        id: NoteId,
        dest: &Path,
        cx: &mut Context<Self>,
    ) -> bool {
        match self.library.export_markdown_file(id, dest) {
            Ok(()) => {
                let path = dest.display();
                let message = self.text_fmt(AppText::ExportedNote, &[("path", &path)]);
                self.toast(message, false, cx);
                true
            }
            Err(error) => {
                self.toast_error(AppText::ExportFailed, &error, cx);
                false
            }
        }
    }

    /// Stores pasted or picked image bytes; returns the Markdown path
    /// (`images/<uuid>.<ext>`) to insert.
    pub fn save_pasted_image(
        &mut self,
        bytes: &[u8],
        ext: &str,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        match self.library.save_image_bytes(bytes, ext) {
            Ok(path) => Some(path),
            Err(error) => {
                self.toast_error(AppText::ImageSaveFailed, &error, cx);
                None
            }
        }
    }

    // ----- Configuration -------------------------------------------------

    /// [`Self::save_config`] for one change to the settings in use.
    pub fn change_config(
        &mut self,
        change: impl FnOnce(&mut AppConfig),
        cx: &mut Context<Self>,
    ) -> bool {
        let mut config = self.config.clone();
        change(&mut config);
        self.save_config(&config, cx)
    }

    /// Persists `config` and applies every side effect of the change: UI
    /// locale, theme, launch at login, global shortcuts and the data folder.
    ///
    /// A new data folder is opened and loaded before anything is saved: if
    /// that fails, the previous settings and library stay in use untouched
    /// and `false` is returned, so a folder that cannot be read never becomes
    /// the saved choice. Then the file is written; if that fails nothing else
    /// changes. OS integrations that fail afterwards are toasted but keep the
    /// saved choice, so the next launch retries them.
    pub fn save_config(&mut self, config: &AppConfig, cx: &mut Context<Self>) -> bool {
        let mut config = config.sanitized();
        if config == self.config {
            return true;
        }
        let new_dir = config.effective_data_dir(&self.dirs);
        let new_library = if new_dir == self.config.effective_data_dir(&self.dirs) {
            None
        } else if self.is_migrating() {
            // The copy in flight would switch folders again when it ends.
            self.toast_error(AppText::OpenDataFolderFailed, &CoreError::DataDirBusy, cx);
            cx.notify();
            return false;
        } else {
            match open_store(&new_dir).and_then(NoteLibrary::load) {
                Ok(library) => Some(library),
                Err(error) => {
                    self.toast_error(AppText::OpenDataFolderFailed, &error, cx);
                    // Re-render so controls show the unchanged setting.
                    cx.notify();
                    return false;
                }
            }
        };
        // Launch at login is the one setting whose OS side is checked first:
        // a switch that shows "on" while the OS refused the entry would lie,
        // and nothing retries it later. The other settings still save.
        if config.launch_at_login != self.config.launch_at_login
            && let Err(error) = crate::platform_runtime::sync_autostart(config.launch_at_login)
        {
            self.toast_error(AppText::LaunchAtLoginFailed, &format!("{error:#}"), cx);
            config.launch_at_login = self.config.launch_at_login;
            if config == self.config {
                // Re-render so the switch snaps back.
                cx.notify();
                return false;
            }
        }
        if let Err(error) = config.save(&self.dirs.config_file()) {
            self.toast_error(AppText::SettingsSaveFailed, &error, cx);
            // The OS entry must keep matching the setting that stays in use.
            if config.launch_at_login != self.config.launch_at_login
                && let Err(error) =
                    crate::platform_runtime::sync_autostart(self.config.launch_at_login)
            {
                tracing::warn!("could not restore launch at login: {error:#}");
            }
            // Re-render so controls show the unchanged setting.
            cx.notify();
            return false;
        }
        let old = std::mem::replace(&mut self.config, config);

        let locale = resolve_locale(&self.config);
        if locale != self.locale {
            self.locale = locale;
            gpui_kit::component::set_locale(locale.tag());
            crate::platform_runtime::relocalize_tray(locale, cx);
            crate::commands::install_app_menu(locale, cx);
        }

        // Only touches what differs.
        crate::theme::sync_theme(&self.config, Some(cx.window_appearance()), cx);

        if old.hotkeys != self.config.hotkeys {
            for failure in crate::platform_runtime::apply_hotkeys(&self.config.hotkeys, cx) {
                let message = self.text_fmt(
                    AppText::HotkeyUnavailable,
                    &[
                        ("shortcut", &failure.accelerator),
                        ("error", &failure.error),
                    ],
                );
                self.toast(message, true, cx);
            }
        }

        if let Some(library) = new_library {
            self.replace_library(library, cx);
        }

        cx.emit(AppEvent::ConfigChanged);
        cx.notify();
        true
    }

    /// Zooms the whole interface one step (keyboard zoom): saves the new UI
    /// scale and toasts it. The toast also shows at the limits, so a key
    /// press there never looks ignored.
    pub fn zoom(&mut self, step: ZoomStep, cx: &mut Context<Self>) {
        let mut config = self.config.clone();
        config.ui_scale = step.apply(config.ui_scale);
        if !self.save_config(&config, cx) {
            return; // Already toasted.
        }
        let percent = ui_scale_percent(self.config.ui_scale);
        let message = self.text_fmt(AppText::UiScaleChanged, &[("percent", &percent)]);
        self.toast(message, false, cx);
    }

    // ----- Data folder ---------------------------------------------------

    /// Asks every editor to save now; see [`AppEvent::FlushEditors`].
    pub fn request_flush(&mut self, cx: &mut Context<Self>) {
        cx.emit(AppEvent::FlushEditors);
    }

    /// Copies the data folder to `target` (which must be empty of Floret
    /// data) in the background, then switches to it by saving
    /// `data_dir_override`. The old folder is left in place.
    ///
    /// Editors save first. While the copy runs the library is read-only
    /// ([`Self::is_migrating`]): edits fail with a "being moved" error and
    /// stay unsaved in their editors, which write them into the new folder
    /// once it is in use (or back into the old one if the copy fails).
    pub fn start_data_dir_migration(&mut self, target: PathBuf, cx: &mut Context<Self>) {
        if self.is_migrating() {
            return;
        }
        self.request_flush(cx);
        let this = cx.weak_entity();
        // Deferred work runs after the `FlushEditors` subscribers, so the
        // copy includes what they saved.
        cx.defer(move |cx| {
            this.update(cx, |state, cx| state.copy_data_dir(target, cx))
                .ok();
        });
    }

    fn copy_data_dir(&mut self, target: PathBuf, cx: &mut Context<Self>) {
        if self.is_migrating() {
            return;
        }
        // Take the shared cross-process hold on the main thread before
        // spawning the copy: concurrent writers wait (then fail with busy),
        // and `abandon_migration` can release it synchronously on quit before
        // editors flush their final saves.
        let hold = match self.store().hold_off_writers() {
            Ok(hold) => hold,
            Err(error) => {
                self.toast_error(AppText::MigrateDataFailed, &error, cx);
                return;
            }
        };
        self.migration = Some(target.clone());
        self.migration_hold = Some(hold);
        self.library.set_read_only(true);
        cx.notify();
        let source = self.store().data_dir().to_path_buf();
        tracing::info!(from = %source.display(), to = %target.display(), "moving the data folder");
        let copy = cx.background_executor().spawn(async move {
            floret_core::storage::migrate_data_dir(&source, &target).map(|()| target)
        });
        cx.spawn(async move |this, cx| {
            let result = copy.await;
            this.update(cx, |state, cx| state.finish_migration(result, cx))
                .ok();
        })
        .detach();
    }

    fn finish_migration(&mut self, result: Result<PathBuf>, cx: &mut Context<Self>) {
        if self.migration.take().is_none() {
            return; // Abandoned while quitting.
        }
        let hold = self.migration_hold.take();
        let moved = match result {
            Ok(target) => self.switch_to_copy(&target, hold, cx),
            Err(error) => {
                drop(hold);
                self.toast_error(AppText::MigrateDataFailed, &error, cx);
                false
            }
        };
        if !moved {
            self.library.set_read_only(false);
            // Reloads were refused during the copy; catch up with whatever
            // other processes changed meanwhile.
            self.reload_from_disk(cx);
        }
        // Edits refused during the copy are still in their editors, or were
        // kept when those closed. The latter are saved right here: the new
        // folder's tiles are restored after this update and must see which
        // ones were closed meanwhile.
        self.save_pending(cx);
        self.request_flush(cx);
        cx.notify();
    }

    /// Makes the finished copy at `target` the data folder. The old library
    /// is still read-only and `hold` still keeps other processes from writing
    /// there, so nothing lands in the folder being left behind.
    fn switch_to_copy(
        &mut self,
        target: &Path,
        hold: Option<WriterHold>,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut config = self.config.clone();
        config.data_dir_override = Some(target.to_path_buf());
        if !self.save_config(&config, cx) {
            return false;
        }
        if let Some(hold) = hold
            && let Err(error) = hold.mark_moved(target)
        {
            tracing::warn!(%error, "could not mark the old data folder as moved");
        }
        let path = target.display();
        let message = self.text_fmt(AppText::MigrateDataDone, &[("path", &path)]);
        self.toast(message, false, cx);
        true
    }

    /// Prepares for the editors' final saves, which run after this, and
    /// makes the last attempt to write text that closed editors left behind.
    pub fn prepare_to_quit(&mut self) {
        self.abandon_migration();
        self.library.save_pending();
        if self.library.has_pending() {
            tracing::error!("quitting with changes that could not be saved");
        }
    }

    /// Ends a migration without switching folders because the app is
    /// quitting: the old folder stays current, so final saves must be allowed
    /// to land in it. The background copy is abandoned with the process; the
    /// half-filled target is left for the user to delete.
    fn abandon_migration(&mut self) {
        if let Some(target) = self.migration.take() {
            tracing::warn!(
                target = %target.display(),
                "quitting while the data folder was being moved; the move is abandoned"
            );
            // Release the shared cross-process hold first so editors' final
            // exclusive saves are never blocked by it.
            self.migration_hold = None;
            self.library.set_read_only(false);
        }
    }

    // ----- Changes made by other processes -------------------------------

    /// Re-reads every note and category after another process (e.g.
    /// `floret-cli`) changed the data folder, and brings windows in line:
    ///
    /// - tiles of deleted notes close, and so do tiles whose note another
    ///   process marked closed (`tile_open` went from true to false); they
    ///   close without writing `tile_open` back, and save their edits and
    ///   position as any closing tile does;
    /// - notes another process marked open (`tile_open` went from false to
    ///   true) get their tiles through [`AppEvent::RequestOpenTile`];
    /// - a deleted active note gives way to the first visible note, and a
    ///   filter on a deleted category falls back to all notes.
    ///
    /// Open editors keep unsaved text (see `NoteEditorPane::sync_body`).
    /// Returns `false`, changing nothing, while the data folder is being
    /// moved (the library is about to be replaced) or when reading failed.
    pub fn reload_from_disk(&mut self, cx: &mut Context<Self>) -> bool {
        if self.is_migrating() {
            tracing::warn!("ignoring a reload request while the data folder is being moved");
            return false;
        }
        let was_open: HashSet<NoteId> = self
            .notes()
            .iter()
            .filter(|note| note.tile_open)
            .map(|note| note.id)
            .collect();
        let changed = match self.library.reload() {
            Ok(changed) => changed,
            Err(error) => {
                self.toast_error(AppText::ActionFailed, &error, cx);
                return false;
            }
        };
        if !changed {
            return false;
        }
        let changes = TileChanges::between(
            &was_open,
            self.library.notes(),
            self.windows.tile_windows.keys().copied(),
        );
        let closing = changes
            .close
            .iter()
            .filter_map(|id| self.windows.take_tile(*id))
            .collect();
        close_windows_after_update(closing, cx);

        // Replaced below in one step, so views see a single selection change.
        let lost_active = self
            .active_note_id
            .take_if(|id| self.library.note(*id).is_none())
            .is_some();
        self.notes_changed(cx);
        if lost_active {
            self.active_note_id = self.visible_note_ids.first().copied();
            cx.emit(AppEvent::ActiveNoteChanged(self.active_note_id));
        }
        for id in changes.open {
            cx.emit(AppEvent::RequestOpenTile(id));
        }
        true
    }

    /// Makes every save fail, as while the data folder is being moved.
    #[cfg(test)]
    pub fn refuse_saves(&mut self, refuse: bool) {
        self.library.set_read_only(refuse);
    }

    // ----- Startup notices -----------------------------------------------

    /// Queues a message for the main window to show when it opens.
    pub fn push_startup_notice(&mut self, message: impl Into<SharedString>, is_error: bool) {
        self.startup_notices.push((message.into(), is_error));
    }

    /// The queued messages, each returned once, and whether they are errors.
    pub fn take_startup_notices(&mut self) -> Vec<(SharedString, bool)> {
        std::mem::take(&mut self.startup_notices)
    }

    // ----- Messages and window requests ----------------------------------

    pub fn toast(
        &mut self,
        message: impl Into<SharedString>,
        is_error: bool,
        cx: &mut Context<Self>,
    ) {
        let message = message.into();
        if is_error {
            tracing::warn!(%message, "error toast");
        }
        cx.emit(AppEvent::Toast { message, is_error });
    }

    pub fn request(&mut self, event: AppEvent, cx: &mut Context<Self>) {
        cx.emit(event);
    }

    // ----- Internals -----------------------------------------------------

    /// Switches to `library` (already loaded from the new data folder).
    fn replace_library(&mut self, mut library: NoteLibrary, cx: &mut Context<Self>) {
        // Unsaved text belongs in the old folder if that still takes it. After
        // a move it does not (it is read-only), and the text comes along.
        self.library.save_pending();
        library.adopt_pending(&mut self.library);
        // Tiles show notes of the old folder. They close silently: their
        // `tile_open` flags belong to the old folder and stay as they are.
        // The new folder's open tiles are restored on `LibraryReplaced`.
        close_windows_after_update(self.windows.take_tiles(), cx);
        // A migration copies note ids, so the selection usually survives.
        let keep = self.active_note_id.filter(|id| library.note(*id).is_some());
        self.library = library;
        self.category_filter = CategoryFilter::All;
        self.notes_changed(cx);
        let next = keep.or_else(|| self.library.notes().first().map(|note| note.id));
        self.set_active_note(next, cx);
        cx.emit(AppEvent::LibraryReplaced);
    }

    /// The note to select after `id` disappears: the next visible one, else
    /// the previous one.
    fn neighbor_of(&self, id: NoteId) -> Option<NoteId> {
        let index = self.visible_note_ids.iter().position(|v| *v == id)?;
        self.visible_note_ids
            .get(index + 1)
            .or_else(|| {
                index
                    .checked_sub(1)
                    .and_then(|i| self.visible_note_ids.get(i))
            })
            .copied()
    }

    fn refresh_visible(&mut self) {
        self.visible_note_ids = self
            .library
            .search_ids(&self.search_query, &self.category_filter);
    }

    fn notes_changed(&mut self, cx: &mut Context<Self>) {
        if self
            .active_note_id
            .is_some_and(|id| self.library.note(id).is_none())
        {
            self.active_note_id = None;
            cx.emit(AppEvent::ActiveNoteChanged(None));
        }
        if let CategoryFilter::Named(name) = &self.category_filter
            && !self.library.categories().iter().any(|c| c.as_str() == name)
        {
            self.category_filter = CategoryFilter::All;
        }
        self.refresh_visible();
        cx.emit(AppEvent::NotesChanged);
        cx.notify();
    }

    /// Emits a change when `result` reports one; toasts errors.
    fn apply(&mut self, result: Result<bool>, cx: &mut Context<Self>) {
        if self.report(result, cx) == Some(true) {
            self.notes_changed(cx);
        }
    }

    /// `Some(value)` on success; refreshes from disk if a note disappeared
    /// elsewhere, and toasts other errors.
    fn report<T>(&mut self, result: Result<T>, cx: &mut Context<Self>) -> Option<T> {
        match result {
            Ok(value) => Some(value),
            Err(CoreError::NoteNotFound(id)) => {
                tracing::info!(%id, "note disappeared on disk; reloading library");
                self.reload_from_disk(cx);
                None
            }
            // The user typed these names; tell what is wrong with them.
            Err(CoreError::InvalidCategory(_)) => {
                self.toast(self.locale.tr(TextKey::CategoryNameInvalid), true, cx);
                None
            }
            Err(CoreError::CategoryExists(_)) => {
                self.toast(self.locale.tr(TextKey::CategoryAlreadyExists), true, cx);
                None
            }
            Err(error) => {
                self.toast_error(AppText::ActionFailed, &error, cx);
                None
            }
        }
    }

    fn toast_error(&mut self, key: AppText, error: &dyn fmt::Display, cx: &mut Context<Self>) {
        let message = self.text_fmt(key, &[("error", error)]);
        self.toast(message, true, cx);
    }

    // `text::tr_app` reads the locale through the global, which would
    // re-borrow this entity while it is being updated; use our own copy.
    fn text(&self, key: AppText) -> &'static str {
        key.get(self.locale)
    }

    pub fn text_fmt(&self, key: AppText, args: &[(&str, &dyn fmt::Display)]) -> String {
        format_template(self.text(key), args)
    }
}

/// The UI locale: the configured one, else the OS language, else English.
pub fn resolve_locale(config: &AppConfig) -> Locale {
    config.locale.unwrap_or_else(system_locale)
}

/// The OS language (see `floret_platform::locale`), else English.
pub fn system_locale() -> Locale {
    supported_locale(&floret_platform::locale::system_locale_tags())
}

/// The first of `tags` (most preferred first) that Floret ships, so a
/// French-then-Chinese preference list picks Chinese; English otherwise.
fn supported_locale(tags: &[String]) -> Locale {
    tags.iter()
        .find_map(|tag| Locale::from_tag(tag))
        .unwrap_or_default()
}

/// The tiles to close and open after the notes were re-read from disk; see
/// [`AppState::reload_from_disk`].
#[derive(Debug, Default, PartialEq, Eq)]
struct TileChanges {
    /// Shown tiles whose note was deleted or marked closed elsewhere.
    close: Vec<NoteId>,
    /// Notes marked open elsewhere that have no tile yet, in sidebar order.
    open: Vec<NoteId>,
}

impl TileChanges {
    /// `was_open`: notes marked open before the reload; `notes`: the notes
    /// now; `shown`: notes with a tracked tile window.
    ///
    /// Only *changes* of the flag count, so tiles hidden with "hide notes"
    /// (still marked open, but closed) stay hidden, and a tile shown while
    /// its flag failed to save stays shown.
    fn between(
        was_open: &HashSet<NoteId>,
        notes: &[Note],
        shown: impl IntoIterator<Item = NoteId>,
    ) -> Self {
        let now: HashMap<NoteId, bool> =
            notes.iter().map(|note| (note.id, note.tile_open)).collect();
        let shown: HashSet<NoteId> = shown.into_iter().collect();
        let mut close: Vec<NoteId> = shown
            .iter()
            .copied()
            .filter(|id| match now.get(id) {
                None => true,
                Some(&open) => !open && was_open.contains(id),
            })
            .collect();
        close.sort_unstable();
        let open = notes
            .iter()
            .filter(|note| {
                note.tile_open && !was_open.contains(&note.id) && !shown.contains(&note.id)
            })
            .map(|note| note.id)
            .collect();
        Self { close, open }
    }
}

/// Closes `windows` once the current update is over.
///
/// Removing a window runs the app's window-closed observers synchronously,
/// and [`crate::commands`] answers those by updating [`AppState`]. Inside an
/// `AppState` update that would lease the entity a second time and panic, so
/// every close requested from state code goes through here. Callers stop
/// tracking the windows first (see [`WindowRegistry::take_tile`]) so the
/// slots are free at once.
fn close_windows_after_update(windows: Vec<AnyWindowHandle>, cx: &mut App) {
    if windows.is_empty() {
        return;
    }
    cx.defer(move |cx| {
        for window in windows {
            // Fails only if the window is already gone.
            window
                .update(cx, |_, window, _| window.remove_window())
                .ok();
        }
    });
}

/// Opens the store and library at the configured data folder.
pub fn open_library(config: &AppConfig, dirs: &AppDirs) -> Result<NoteLibrary> {
    open_store(&config.effective_data_dir(dirs)).and_then(NoteLibrary::load)
}

fn open_store(data_dir: &Path) -> Result<FsNoteStore> {
    Ok(FsNoteStore::open(data_dir)?.with_history_interval(HISTORY_INTERVAL))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use floret_core::config::ThemePreference;
    use floret_core::storage::NoteStore as _;
    use gpui_kit::component::ActiveTheme as _;
    use gpui_kit::{AppContext as _, TestAppContext, px};

    use super::*;
    use crate::test_app::{TestApp, close};

    /// A stand-in window handle: GPUI only creates real ones for real windows.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct FakeWindow(u64);

    impl RegisteredWindow for FakeWindow {
        fn id(&self) -> WindowId {
            WindowId::from(self.0)
        }
    }

    #[test]
    fn window_registry_reserves_slots_while_opening() {
        let mut registry = WindowRegistry::<FakeWindow>::default();
        assert!(registry.begin_open(WindowSlot::Settings));
        assert!(
            !registry.begin_open(WindowSlot::Settings),
            "already opening"
        );
        registry.finish_open(WindowSlot::Settings, None);
        assert!(
            registry.begin_open(WindowSlot::Settings),
            "failed open frees it"
        );
        assert!(registry.begin_open(WindowSlot::QuickNote));
        assert!(
            registry.begin_open(WindowSlot::QuickNote),
            "quick notes stack"
        );
        registry.finish_open(WindowSlot::Settings, None);
        assert!(registry.is_empty());
    }

    #[gpui_kit::test]
    fn what_the_settings_say_about_looks_shows_at_once(cx: &mut TestAppContext) {
        let app = TestApp::start(&[], cx);
        let change = |change: fn(&mut AppConfig), cx: &mut TestAppContext| {
            let state = app.state.clone();
            assert!(state.update(cx, |state, cx| state.change_config(change, cx)));
        };
        change(|config| config.theme = ThemePreference::Dark, cx);
        assert!(cx.read(|cx| cx.theme().is_dark()));
        change(|config| config.theme = ThemePreference::Light, cx);
        assert!(!cx.read(|cx| cx.theme().is_dark()));
        change(|config| config.ui_scale = 1.5, cx);
        assert_eq!(cx.read(|cx| cx.theme().font_size), px(24.));
        change(|config| config.paper_tint = 2., cx);
        let tint = cx.read(|cx| crate::theme::stationery(cx).tint);
        assert!((tint - 2.).abs() < f32::EPSILON);
    }

    #[gpui_kit::test]
    fn a_note_can_be_filed_under_a_new_or_an_existing_name(cx: &mut TestAppContext) {
        let app = TestApp::start(&["first", "second"], cx);
        app.state.update(cx, |state, cx| {
            let category = |state: &AppState, id| state.note(id).expect("note").category.clone();
            assert!(state.set_note_category(app.notes[0], " Work ", cx));
            assert!(state.set_note_category(app.notes[1], "Work", cx));
            assert!(
                state.set_note_category(app.notes[1], "Work", cx),
                "already filed there"
            );
            assert_eq!(category(state, app.notes[0]), "Work");
            assert_eq!(category(state, app.notes[1]), "Work");

            assert!(!state.set_note_category(app.notes[1], "a/b", cx));
            assert_eq!(category(state, app.notes[1]), "Work");
            assert_eq!(state.categories().len(), 1);
        });
    }

    #[gpui_kit::test]
    fn a_refused_category_name_is_explained(cx: &mut TestAppContext) {
        let app = TestApp::start(&["note"], cx);
        let toasts = Rc::new(RefCell::new(Vec::new()));
        let _subscription = cx.update(|cx| {
            let toasts = toasts.clone();
            cx.subscribe(&app.state, move |_, event: &AppEvent, _| {
                if let AppEvent::Toast { message, .. } = event {
                    toasts.borrow_mut().push(message.to_string());
                }
            })
        });
        app.state.update(cx, |state, cx| {
            assert!(!state.set_note_category(app.notes[0], "a/b", cx));
            assert!(state.create_category("Work", cx).is_some());
            assert!(state.create_category("Work", cx).is_none());
        });
        cx.run_until_parked();
        let explained = [TextKey::CategoryNameInvalid, TextKey::CategoryAlreadyExists]
            .map(|text| Locale::English.tr(text));
        assert_eq!(*toasts.borrow(), explained);
    }

    #[test]
    fn taken_tiles_free_their_slots_and_are_not_reported_again() {
        let (a, b) = (NoteId::new(), NoteId::new());
        let mut registry = WindowRegistry::<FakeWindow>::default();
        for (note, window) in [(a, FakeWindow(1)), (b, FakeWindow(2))] {
            assert!(registry.begin_open(WindowSlot::Tile(note)));
            registry.finish_open(WindowSlot::Tile(note), Some(window));
        }
        registry.finish_open(WindowSlot::Main, Some(FakeWindow(3)));

        assert_eq!(registry.take_tile(a), Some(FakeWindow(1)));
        assert_eq!(registry.take_tile(a), None);
        assert!(
            registry.begin_open(WindowSlot::Tile(a)),
            "the slot is free before the old window is gone"
        );
        registry.finish_open(WindowSlot::Tile(a), None);
        // The deferred close later reports the window; it is no longer ours.
        assert_eq!(registry.forget(FakeWindow(1).id()), None);

        assert_eq!(registry.take_tiles(), vec![FakeWindow(2)]);
        assert_eq!(registry.forget(FakeWindow(2).id()), None);
        assert_eq!(registry.forget(FakeWindow(3).id()), Some(WindowSlot::Main));
        assert!(registry.is_empty());
    }

    fn note_marked_open(open: bool) -> Note {
        let mut note = Note::new("body");
        note.tile_open = open;
        note
    }

    #[test]
    fn reloads_close_tiles_of_deleted_or_closed_notes_only() {
        let kept = note_marked_open(true);
        let closed_elsewhere = note_marked_open(false);
        let deleted = NoteId::new();
        // Marked closed before the reload too, e.g. its flag failed to save.
        let never_marked = note_marked_open(false);
        let was_open = HashSet::from([kept.id, closed_elsewhere.id, deleted]);
        let notes = [kept.clone(), closed_elsewhere.clone(), never_marked.clone()];

        let changes = TileChanges::between(
            &was_open,
            &notes,
            [kept.id, closed_elsewhere.id, deleted, never_marked.id],
        );
        let mut expected = vec![closed_elsewhere.id, deleted];
        expected.sort_unstable();
        assert_eq!(changes.close, expected);
        assert!(changes.open.is_empty());
    }

    #[test]
    fn reloads_open_tiles_only_for_notes_newly_marked_open() {
        let newly_open = note_marked_open(true);
        let already_shown = note_marked_open(true);
        // Hidden with "hide notes": still marked open, but has no window.
        let hidden = note_marked_open(true);
        let closed = note_marked_open(false);
        let was_open = HashSet::from([hidden.id]);
        let notes = [newly_open.clone(), already_shown.clone(), hidden, closed];

        let changes = TileChanges::between(&was_open, &notes, [already_shown.id]);
        assert_eq!(changes.open, vec![newly_open.id]);
        assert!(changes.close.is_empty());
        assert_eq!(
            TileChanges::between(&HashSet::new(), &[], []),
            TileChanges::default()
        );
    }

    /// Opens the tile of `note` like the "show as tile" command does.
    fn open_tile(app: &TestApp, note: NoteId, cx: &mut TestAppContext) -> AnyWindowHandle {
        cx.update(|cx| crate::views::tile::open_tile_window(note, cx));
        cx.run_until_parked();
        app.state
            .read_with(cx, |state, _| state.windows.tile_windows[&note])
    }

    fn shown_tiles(app: &TestApp, cx: &TestAppContext) -> Vec<NoteId> {
        app.state.read_with(cx, |state, _| {
            state.windows.tile_windows.keys().copied().collect()
        })
    }

    #[gpui_kit::test]
    fn moving_the_data_folder_keeps_what_happened_meanwhile(cx: &mut TestAppContext) {
        let app = TestApp::start(&["kept open", "closed"], cx);
        let (kept_open, closed) = (app.notes[0], app.notes[1]);
        open_tile(&app, kept_open, cx);
        let closing = open_tile(&app, closed, cx);
        let target = tempfile::tempdir().expect("temp dir");
        let folder = target.path().join("moved");

        app.state.update(cx, |state, cx| {
            state.start_data_dir_migration(folder.clone(), cx);
        });
        assert!(app.state.read_with(cx, |state, _| state.is_migrating()));
        // The user goes on while the copy runs: puts one tile away and closes
        // an editor with text that cannot be saved right now.
        cx.update(|cx| crate::views::tile::close_tile_window(closed, cx));
        assert!(cx.update_window(closing, |_, _, _| ()).is_err());
        app.state.update(cx, |state, cx| {
            assert!(state.update_note_body(closed, "typed", cx).is_err());
            state.keep_unsaved_body(closed, "typed".to_owned(), cx);
        });
        cx.run_until_parked();

        app.state.read_with(cx, |state, _| {
            assert!(!state.is_migrating());
            assert_eq!(state.store().data_dir(), folder);
            assert_eq!(state.config().data_dir_override.as_deref(), Some(&*folder));
            assert_eq!(state.note(closed).expect("note").body, "typed");
        });
        let moved = FsNoteStore::open(&folder).expect("open the new folder");
        let stored = moved.load(closed).expect("load");
        assert_eq!(stored.body, "typed");
        assert!(!stored.tile_open);
        assert_eq!(shown_tiles(&app, cx), [kept_open]);
    }

    #[gpui_kit::test]
    fn a_failed_move_picks_up_what_changed_meanwhile(cx: &mut TestAppContext) {
        let app = TestApp::start(&["before"], cx);
        let note = app.notes[0];
        // Not an empty folder: the move is refused.
        let target = tempfile::tempdir().expect("temp dir");
        std::fs::create_dir(target.path().join("notes")).expect("dir");
        std::fs::write(target.path().join("notes/other.md"), "other").expect("write");

        app.state.update(cx, |state, cx| {
            state.start_data_dir_migration(target.path().to_path_buf(), cx);
            // Would be reported by the file watcher and refused as a reload.
        });
        let file = app
            .state
            .read_with(cx, |state, _| state.store().note_path(note));
        std::fs::write(file, "edited elsewhere").expect("write");
        app.state.update(cx, |state, cx| {
            assert!(!state.reload_from_disk(cx), "refused while moving");
        });
        cx.run_until_parked();

        app.state.read_with(cx, |state, _| {
            assert!(!state.is_migrating());
            assert_eq!(state.config().data_dir_override, None);
            assert_eq!(state.note(note).expect("note").body, "edited elsewhere");
        });
    }

    #[gpui_kit::test]
    fn a_write_that_finds_its_note_deleted_closes_the_tile(cx: &mut TestAppContext) {
        let app = TestApp::start(&["note", "existing"], cx);
        let main = app.open_main(cx);
        open_tile(&app, app.notes[0], cx);
        app.other_process()
            .delete(app.notes[0], DeleteMode::Permanent)
            .expect("delete elsewhere");
        app.state.update(cx, |state, cx| {
            state.set_note_color(app.notes[0], NoteColor::Blue, cx);
        });
        cx.run_until_parked();
        assert_eq!(shown_tiles(&app, cx), []);
        close(main, cx);
    }

    /// P0 regression guard. Removing a window runs the window-closed
    /// observers synchronously, and those update `AppState`; doing it inside
    /// an `AppState` update panics with a double lease. A test only catches
    /// that on the path it takes, so this pins the rule at the source level:
    /// state code closes windows only through `close_windows_after_update`.
    #[test]
    fn state_code_closes_windows_only_after_the_update() {
        let source = include_str!("state.rs").replace("\r\n", "\n");
        let needle = concat!(".remove", "_window()");
        let helper_start = source
            .find("fn close_windows_after_update(")
            .expect("helper exists");
        let helper_end = helper_start + source[helper_start..].find("\n}\n").expect("helper ends");
        let hits: Vec<usize> = source.match_indices(needle).map(|(at, _)| at).collect();
        assert_eq!(hits.len(), 1, "one window removal in state code: {hits:?}");
        assert!(
            (helper_start..helper_end).contains(&hits[0]),
            "the removal must be the deferred one in close_windows_after_update"
        );
        let defer = source[helper_start..helper_end]
            .find("cx.defer(")
            .expect("the helper defers");
        assert!(
            helper_start + defer < hits[0],
            "removal happens inside the deferred closure"
        );
    }

    #[test]
    fn system_locale_defaults_to_a_supported_language() {
        // The environment is not under test control; the result must simply
        // be one of the supported locales.
        assert!(Locale::ALL.contains(&system_locale()));
    }

    #[test]
    fn supported_locale_takes_the_first_shipped_language() {
        let tags = |tags: &[&str]| tags.iter().map(|t| (*t).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            supported_locale(&tags(&["zh-TW", "en-US"])),
            Locale::TraditionalChinese
        );
        assert_eq!(
            supported_locale(&tags(&["fr-FR", "zh-Hans-CN"])),
            Locale::SimplifiedChinese
        );
        assert_eq!(
            supported_locale(&tags(&["zh-Hant-HK"])),
            Locale::TraditionalChinese
        );
        assert_eq!(supported_locale(&tags(&["en-GB"])), Locale::English);
        assert_eq!(supported_locale(&tags(&["de-DE"])), Locale::English);
        assert_eq!(supported_locale(&[]), Locale::English);
    }

    fn note_with(kind: NoteKind, always_on_top: bool) -> Note {
        let mut note = Note::new("x");
        note.kind = kind;
        note.always_on_top = always_on_top;
        note
    }

    #[test]
    fn tile_layer_round_trips_through_note_fields() {
        for layer in [
            TileLayer::Normal,
            TileLayer::AlwaysOnTop,
            TileLayer::Desktop,
        ] {
            let (kind, on_top) = layer.note_fields();
            assert_eq!(TileLayer::of(&note_with(kind, on_top)), layer);
        }
        // A desktop tile that somehow also has the on-top flag stays pinned.
        assert_eq!(
            TileLayer::of(&note_with(NoteKind::Tile, true)),
            TileLayer::Desktop
        );
    }

    #[test]
    fn tile_layer_toggles_are_mutually_exclusive() {
        use TileLayer::*;
        assert_eq!(Normal.toggle_on_top(), AlwaysOnTop);
        assert_eq!(AlwaysOnTop.toggle_on_top(), Normal);
        assert_eq!(Desktop.toggle_on_top(), AlwaysOnTop);
        assert_eq!(Normal.toggle_desktop(), Desktop);
        assert_eq!(Desktop.toggle_desktop(), Normal);
        assert_eq!(AlwaysOnTop.toggle_desktop(), Desktop);
    }

    #[test]
    fn unsupported_layers_degrade_to_normal() {
        let none = WindowCapabilities {
            always_on_top: false,
            desktop_layer: false,
            skip_taskbar: false,
            click_through: false,
            window_at: false,
            placement: false,
        };
        let all = WindowCapabilities {
            always_on_top: true,
            desktop_layer: true,
            skip_taskbar: true,
            click_through: true,
            window_at: true,
            placement: true,
        };
        for layer in [
            TileLayer::Normal,
            TileLayer::AlwaysOnTop,
            TileLayer::Desktop,
        ] {
            assert_eq!(layer.window_layer(&none), WindowLayer::Normal);
        }
        assert_eq!(
            TileLayer::AlwaysOnTop.window_layer(&all),
            WindowLayer::AlwaysOnTop
        );
        assert_eq!(TileLayer::Desktop.window_layer(&all), WindowLayer::Desktop);
        assert_eq!(TileLayer::Normal.window_layer(&all), WindowLayer::Normal);
    }
}
