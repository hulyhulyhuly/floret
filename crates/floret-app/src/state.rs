//! Application state shared by every window.
//!
//! [`AppState`] lives in an [`Entity`] stored in the [`FloretAppGlobal`]
//! global. Views read it in `render`, call its methods to change notes, and
//! observe it (`cx.observe`) to re-render or subscribe to [`AppEvent`]s for
//! one-off reactions such as toasts. Requests to open windows are events too,
//! so views never depend on each other; [`crate::commands`] routes them.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::Path;

use floret_core::Result;
use floret_core::config::AppConfig;
use floret_core::i18n::Locale;
use floret_core::model::{CategoryName, Note, NoteColor, NoteGeometry, NoteId, NoteKind, ViewMode};
use floret_core::storage::{AppDirs, DeleteMode, FsNoteStore};
use floret_platform::window_ext::{WindowCapabilities, WindowLayer};
use gpui_kit::{
    AnyWindowHandle, App, Context, Entity, EventEmitter, Global, SharedString, WindowId,
};

use crate::library::{CategoryFilter, NoteLibrary};
use crate::text::{AppText, format_template};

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
    RequestOpenTile(NoteId),
    RequestOpenQuickNote,
    RequestOpenSettings,
    RequestOpenAbout,
    RequestOpenMain,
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
    Tile(NoteId),
    QuickNote,
}

/// Every open window, so commands can focus instead of duplicating them.
///
/// GPUI opens windows asynchronously, so a slot is reserved with
/// [`Self::begin_open`] before the request and filled by
/// [`Self::finish_open`] once the window exists; a second request in between
/// is ignored instead of opening a duplicate.
#[derive(Default)]
pub struct WindowRegistry {
    pub main_window: Option<AnyWindowHandle>,
    pub tile_windows: HashMap<NoteId, AnyWindowHandle>,
    pub quick_note_windows: Vec<AnyWindowHandle>,
    pub settings_window: Option<AnyWindowHandle>,
    pub about_window: Option<AnyWindowHandle>,
    opening: HashSet<WindowSlot>,
}

impl WindowRegistry {
    /// The open window in a single-instance slot ([`WindowSlot::QuickNote`]
    /// allows many and always returns `None`).
    pub fn get(&self, slot: WindowSlot) -> Option<AnyWindowHandle> {
        match slot {
            WindowSlot::Main => self.main_window,
            WindowSlot::Settings => self.settings_window,
            WindowSlot::About => self.about_window,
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
    pub fn finish_open(&mut self, slot: WindowSlot, handle: Option<AnyWindowHandle>) {
        self.opening.remove(&slot);
        let Some(handle) = handle else { return };
        match slot {
            WindowSlot::Main => self.main_window = Some(handle),
            WindowSlot::Settings => self.settings_window = Some(handle),
            WindowSlot::About => self.about_window = Some(handle),
            WindowSlot::Tile(id) => {
                self.tile_windows.insert(id, handle);
            }
            WindowSlot::QuickNote => self.quick_note_windows.push(handle),
        }
    }

    /// Drops a closed window; returns the slot it occupied.
    pub fn forget(&mut self, id: WindowId) -> Option<WindowSlot> {
        fn take_if(slot: &mut Option<AnyWindowHandle>, id: WindowId) -> bool {
            if slot.is_some_and(|handle| handle.window_id() == id) {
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
        if let Some(note_id) = self
            .tile_windows
            .iter()
            .find_map(|(note_id, handle)| (handle.window_id() == id).then_some(*note_id))
        {
            self.tile_windows.remove(&note_id);
            return Some(WindowSlot::Tile(note_id));
        }
        let before = self.quick_note_windows.len();
        self.quick_note_windows
            .retain(|handle| handle.window_id() != id);
        (self.quick_note_windows.len() != before).then_some(WindowSlot::QuickNote)
    }

    /// Tile and quick-note windows: what "show/hide all notes" acts on.
    pub fn note_windows(&self) -> impl Iterator<Item = AnyWindowHandle> + '_ {
        self.tile_windows
            .values()
            .chain(&self.quick_note_windows)
            .copied()
    }

    pub fn is_empty(&self) -> bool {
        self.main_window.is_none()
            && self.settings_window.is_none()
            && self.about_window.is_none()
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
            windows: WindowRegistry::default(),
        };
        state.refresh_visible();
        state
    }

    // ----- Reads ---------------------------------------------------------

    pub fn config(&self) -> &AppConfig {
        &self.config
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

    pub fn note(&self, id: NoteId) -> Option<&Note> {
        self.library.note(id)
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
        if self.library.update_body(id, body)? {
            self.notes_changed(cx);
        }
        Ok(())
    }

    pub fn update_note_title(&mut self, id: NoteId, title: Option<&str>, cx: &mut Context<Self>) {
        let result = self.library.update_title(id, title);
        self.apply(result, cx);
    }

    pub fn set_note_color(&mut self, id: NoteId, color: NoteColor, cx: &mut Context<Self>) {
        let result = self.library.set_color(id, color);
        self.apply(result, cx);
    }

    pub fn set_note_category(&mut self, id: NoteId, category: &str, cx: &mut Context<Self>) {
        let result = self.library.set_category(id, category);
        self.apply(result, cx);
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
        let result = self.library.set_tile_open(id, open);
        self.apply(result, cx);
    }

    /// Moves the note's tile to `layer` (floating above other windows,
    /// pinned to the desktop, or normal); see [`TileLayer`].
    pub fn set_note_layer(&mut self, id: NoteId, layer: TileLayer, cx: &mut Context<Self>) {
        let (kind, on_top) = layer.note_fields();
        let result = self.library.set_layer(id, kind, on_top);
        self.apply(result, cx);
    }

    /// Stores a tile's window bounds. Geometry is not shown anywhere, so
    /// observers are not woken for it.
    pub fn update_note_geometry(
        &mut self,
        id: NoteId,
        geometry: NoteGeometry,
        cx: &mut Context<Self>,
    ) {
        if self.note(id).is_none() {
            return;
        }
        let result = self.library.update_geometry(id, geometry);
        self.report(result, cx);
    }

    /// Toggles the `task_index`-th task checkbox (document order).
    pub fn toggle_task_checkbox(&mut self, id: NoteId, task_index: usize, cx: &mut Context<Self>) {
        let result = self.library.toggle_task(id, task_index);
        self.apply(result, cx);
    }

    /// Moves a note to the OS trash and closes its tile.
    pub fn delete_note(&mut self, id: NoteId, cx: &mut Context<Self>) -> bool {
        let next = self.neighbor_of(id);
        if let Err(error) = self.library.delete_note(id, DeleteMode::Trash) {
            self.toast_error(AppText::DeleteFailed, &error, cx);
            return false;
        }
        if let Some(handle) = self.windows.tile_windows.remove(&id) {
            handle
                .update(cx, |_, window, _| window.remove_window())
                .ok();
        }
        if self.active_note_id == Some(id) {
            self.set_active_note(next, cx);
        }
        self.notes_changed(cx);
        self.toast(self.text(AppText::NoteMovedToTrash), false, cx);
        true
    }

    /// Removes a note nobody wrote anything in (e.g. a quick note closed
    /// right away) without a trip through the trash or a toast.
    pub fn discard_note_if_empty(&mut self, id: NoteId, cx: &mut Context<Self>) {
        let empty = self
            .note(id)
            .is_some_and(|note| note.body.trim().is_empty() && note.title_override.is_none());
        if !empty {
            return;
        }
        let result = self.library.delete_note(id, DeleteMode::Permanent);
        if self.report(result, cx).is_some() {
            self.notes_changed(cx);
        }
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

    /// Persists `config` and applies every side effect of the change: UI
    /// locale, theme, launch at login, global shortcuts and the data folder.
    ///
    /// The file is written first; if that fails nothing else changes. OS
    /// integrations that then fail are toasted but keep the saved choice, so
    /// the next launch retries them.
    pub fn save_config(&mut self, config: &AppConfig, cx: &mut Context<Self>) -> bool {
        let mut config = config.sanitized();
        if config == self.config {
            return true;
        }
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
            return false;
        }
        let old = std::mem::replace(&mut self.config, config);

        let locale = resolve_locale(&self.config);
        if locale != self.locale {
            self.locale = locale;
            gpui_kit::component::set_locale(locale.tag());
            crate::platform_runtime::relocalize_tray(locale, cx);
        }

        if old.theme != self.config.theme {
            crate::theme::sync_theme(self.config.theme, Some(cx.window_appearance()), cx);
        }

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

        let old_dir = old.effective_data_dir(&self.dirs);
        let new_dir = self.config.effective_data_dir(&self.dirs);
        if old_dir != new_dir {
            self.reopen_library(&new_dir, cx);
        }

        cx.emit(AppEvent::ConfigChanged);
        cx.notify();
        true
    }

    // ----- Data folder ---------------------------------------------------

    /// Asks every editor to save now; see [`AppEvent::FlushEditors`].
    pub fn request_flush(&mut self, cx: &mut Context<Self>) {
        cx.emit(AppEvent::FlushEditors);
    }

    /// Copies the data folder to `target` (which must be empty of Floret
    /// data), then switches to it by saving `data_dir_override`. The old
    /// folder is left in place. Call after editors flushed (see
    /// [`Self::request_flush`]); runs on the main thread, so no save can
    /// touch the source while it is copied.
    pub fn migrate_data_dir(&mut self, target: &Path, cx: &mut Context<Self>) -> bool {
        let source = self.store().data_dir().to_path_buf();
        if let Err(error) = floret_core::storage::migrate_data_dir(&source, target) {
            self.toast_error(AppText::MigrateDataFailed, &error, cx);
            return false;
        }
        let mut config = self.config.clone();
        config.data_dir_override = Some(target.to_path_buf());
        if !self.save_config(&config, cx) {
            return false;
        }
        let path = target.display();
        let message = self.text_fmt(AppText::MigrateDataDone, &[("path", &path)]);
        self.toast(message, false, cx);
        true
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

    fn reopen_library(&mut self, dir: &Path, cx: &mut Context<Self>) {
        let result = FsNoteStore::open(dir).and_then(NoteLibrary::load);
        let Some(library) = self.report(result, cx) else {
            return;
        };
        // Tiles show notes of the old folder; their ids mean nothing now.
        for (_, handle) in self.windows.tile_windows.drain() {
            handle
                .update(cx, |_, window, _| window.remove_window())
                .ok();
        }
        self.library = library;
        self.category_filter = CategoryFilter::All;
        self.notes_changed(cx);
        let first = self.library.notes().first().map(|note| note.id);
        self.set_active_note(first, cx);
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

    /// `Some(value)` on success; toasts the error otherwise.
    fn report<T>(&mut self, result: Result<T>, cx: &mut Context<Self>) -> Option<T> {
        match result {
            Ok(value) => Some(value),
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

    fn text_fmt(&self, key: AppText, args: &[(&str, &dyn fmt::Display)]) -> String {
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

/// Opens the store and library at the configured data folder.
pub fn open_library(config: &AppConfig, dirs: &AppDirs) -> Result<NoteLibrary> {
    let store = FsNoteStore::open(config.effective_data_dir(dirs))?;
    NoteLibrary::load(store)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_registry_reserves_slots_while_opening() {
        let mut registry = WindowRegistry::default();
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
        };
        let all = WindowCapabilities {
            always_on_top: true,
            desktop_layer: true,
            skip_taskbar: true,
            click_through: true,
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
