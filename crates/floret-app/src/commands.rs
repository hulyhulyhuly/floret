//! App-wide commands: global action handlers, routing of window requests,
//! window lifecycle (close to tray / quit) and OS event dispatch.

use floret_core::config::ZoomStep;
use floret_core::i18n::{Locale, TextKey};
use floret_core::model::NoteId;
use floret_platform::hotkey::HotkeyAction;
use floret_platform::single_instance::InstanceMessage;
use floret_platform::tray::TrayCommand;
use gpui_kit::{AnyWindowHandle, App, Entity, Menu, MenuItem, OperatingSystem, WindowId};

use crate::actions::{
    NewNote, OpenAbout, OpenSettings, OpenShortcutsReference, QuickNote, Quit, ZoomIn, ZoomOut,
    ZoomReset,
};
use crate::library::CategoryFilter;
use crate::platform_runtime::{self, PlatformEvent};
use crate::state::{AppEvent, AppState, FloretAppGlobal, WindowSlot};
use crate::views;

/// Wires everything that is not owned by a single window. Call once, after
/// the [`FloretAppGlobal`] is installed and before any window opens.
pub fn install(state: &Entity<AppState>, cx: &mut App) {
    // Registered before any editor exists, so it runs before their final
    // saves: a data folder copy cut short by quitting must not leave the
    // library read-only for them.
    let quitting_state = state.downgrade();
    cx.on_app_quit(move |cx| {
        quitting_state
            .update(cx, |state, _| state.prepare_to_quit())
            .ok();
        async {}
    })
    .detach();
    register_global_actions(cx);
    let locale = state.read(cx).locale();
    install_app_menu(locale, cx);
    route_window_requests(state, cx);
    install_window_lifecycle(cx);
}

/// Fills the macOS menu bar with labels in `locale`; other systems have none.
///
/// It is more than a second way to reach these commands: key bindings are
/// dispatched through a window, so once the last one is closed to the tray,
/// only the menu still answers ⌘Q, ⌘N and ⌘,.
pub fn install_app_menu(locale: Locale, cx: &mut App) {
    if crate::keycaps::host_os(cx) == OperatingSystem::Mac {
        cx.set_menus([app_menu(locale)]);
    }
}

/// The application menu. macOS titles it with the app's own name.
fn app_menu(locale: Locale) -> Menu {
    Menu::new(floret_core::APP_NAME).items([
        MenuItem::action(locale.tr(TextKey::SettingsAbout), OpenAbout),
        MenuItem::separator(),
        MenuItem::action(locale.tr(TextKey::TraySettings), OpenSettings),
        MenuItem::separator(),
        MenuItem::action(locale.tr(TextKey::NewNote), NewNote),
        MenuItem::action(locale.tr(TextKey::QuickNote), QuickNote),
        MenuItem::separator(),
        MenuItem::action(locale.tr(TextKey::TrayQuit), Quit),
    ])
}

/// macOS asked the running app to show itself: its Dock icon was clicked, or
/// it was opened again from Finder.
pub fn reopen(cx: &mut App) {
    // Nothing to show yet while the app is still starting.
    let Some(state) = FloretAppGlobal::try_state(cx) else {
        return;
    };
    // macOS brings such a window forward by itself, and the main window must
    // not cover it. Tiles do not count: they stay open while the app is
    // closed to the tray.
    let windows = &state.read(cx).windows;
    let other_window = windows.settings_window.is_some()
        || windows.about_window.is_some()
        || windows.color_editor_window.is_some()
        || !windows.quick_note_windows.is_empty();
    if !other_window {
        views::main_window::open_or_focus_main_window(cx);
    }
}

/// Fallback handlers: actions bubble up from the focused window to these
/// unless a view handles them first.
fn register_global_actions(cx: &mut App) {
    cx.on_action(|_: &NewNote, cx| new_note_in_main_window(cx));
    cx.on_action(|_: &QuickNote, cx| views::notepad::open_quick_note_window(None, cx));
    cx.on_action(|_: &OpenSettings, cx| views::settings::open_settings_window(cx));
    cx.on_action(|_: &OpenShortcutsReference, cx| {
        views::settings::open_settings_window_at(views::settings::SettingsPage::Shortcuts, cx);
    });
    cx.on_action(|_: &OpenAbout, cx| views::about::open_about_window(cx));
    cx.on_action(|_: &ZoomIn, cx| zoom(ZoomStep::In, cx));
    cx.on_action(|_: &ZoomOut, cx| zoom(ZoomStep::Out, cx));
    cx.on_action(|_: &ZoomReset, cx| zoom(ZoomStep::Reset, cx));
    cx.on_action(|_: &Quit, cx| quit(cx));
}

/// Keyboard zoom from any window; see [`AppState::zoom`].
fn zoom(step: ZoomStep, cx: &mut App) {
    let state = FloretAppGlobal::state(cx);
    state.update(cx, |state, cx| state.zoom(step, cx));
}

/// Views ask for windows through [`AppEvent`]s so they never depend on one
/// another; this turns the requests into window operations.
fn route_window_requests(state: &Entity<AppState>, cx: &mut App) {
    cx.subscribe(state, |_, event: &AppEvent, cx| match event {
        AppEvent::RequestOpenTile(id) => views::tile::open_tile_window(*id, cx),
        AppEvent::RequestOpenQuickNote => views::notepad::open_quick_note_window(None, cx),
        AppEvent::RequestOpenSettings => views::settings::open_settings_window(cx),
        AppEvent::RequestOpenAbout => views::about::open_about_window(cx),
        AppEvent::RequestOpenMain => views::main_window::open_or_focus_main_window(cx),
        // The old folder's tiles are closing; re-target the file watcher and
        // open the new folder's tiles.
        AppEvent::LibraryReplaced => {
            let new_dir = FloretAppGlobal::state(cx)
                .read(cx)
                .store()
                .data_dir()
                .to_path_buf();
            platform_runtime::watch_data_dir(&new_dir, cx);
            restore_tiles(cx);
        }
        AppEvent::NotesChanged
        | AppEvent::ActiveNoteChanged(_)
        | AppEvent::ConfigChanged
        | AppEvent::FlushEditors
        | AppEvent::RequestLinkPicker(_)
        | AppEvent::Toast { .. } => {}
    })
    .detach();
}

/// The app runs with `QuitMode::Explicit` (see `main`): GPUI never quits on
/// its own when the last window closes, on any platform, so this decides.
/// Closing the main window hides to the tray when configured and possible,
/// otherwise it quits; losing the last window without a tray quits.
fn install_window_lifecycle(cx: &mut App) {
    cx.on_window_closed(|cx, window_id| {
        // GPUI calls this synchronously from whatever removed the window,
        // which may be an update of `AppState` (or of a view holding it);
        // updating the state here would then lease it twice and panic.
        cx.defer(move |cx| handle_window_closed(window_id, cx));
    })
    .detach();
}

fn handle_window_closed(window_id: WindowId, cx: &mut App) {
    let Some(state) = FloretAppGlobal::try_state(cx) else {
        return;
    };
    let slot = state.update(cx, |state, _| state.windows.forget(window_id));
    let tray = platform_runtime::tray_active(cx);
    let quit_now = {
        let state = state.read(cx);
        should_quit_after_close(
            slot,
            tray,
            state.config().close_to_tray,
            state.windows.is_empty(),
        )
    };
    if quit_now {
        quit(cx);
    }
}

/// Whether closing a window (that occupied `slot`, if still tracked) ends
/// the app. `no_windows_left` is whether the registry is now empty.
fn should_quit_after_close(
    slot: Option<WindowSlot>,
    tray_active: bool,
    close_to_tray: bool,
    no_windows_left: bool,
) -> bool {
    match slot {
        Some(WindowSlot::Main) => !(close_to_tray && tray_active),
        _ => !tray_active && no_windows_left,
    }
}

/// Quits the app. Editors flush unsaved text in their `on_app_quit` hooks.
pub fn quit(cx: &mut App) {
    cx.quit();
}

/// "New note" from anywhere: create it, select it and show the main window.
pub fn new_note_in_main_window(cx: &mut App) {
    let state = FloretAppGlobal::state(cx);
    state.update(cx, |state, cx| state.create_and_select_note(cx));
    views::main_window::open_or_focus_main_window(cx);
}

/// Handles a batch of OS events drained in one pump tick, coalescing
/// consecutive reload-triggering IPC messages so a burst of CLI writes does
/// only one disk scan per tick.
pub fn handle_platform_events(events: Vec<PlatformEvent>, cx: &mut App) {
    let mut reloaded = false;
    for event in events {
        handle_platform_event_with_reload(event, &mut reloaded, cx);
    }
}

fn handle_platform_event_with_reload(event: PlatformEvent, reloaded: &mut bool, cx: &mut App) {
    tracing::debug!(?event, "platform event");
    match event {
        PlatformEvent::Tray(command) => {
            *reloaded = false;
            handle_tray_command(command, cx);
        }
        PlatformEvent::TrayActivated => {
            *reloaded = false;
            views::main_window::open_or_focus_main_window(cx);
        }
        PlatformEvent::Hotkey(action) => {
            *reloaded = false;
            handle_hotkey(action, cx);
        }
        PlatformEvent::Instance(message) => handle_instance_message(message, reloaded, cx),
        PlatformEvent::DataDirChanged => ensure_reloaded(reloaded, cx),
    }
}

fn handle_tray_command(command: TrayCommand, cx: &mut App) {
    match command {
        TrayCommand::OpenMain => views::main_window::open_or_focus_main_window(cx),
        TrayCommand::NewNote => views::notepad::open_quick_note_window(None, cx),
        TrayCommand::ShowAll => show_note_windows(cx),
        TrayCommand::HideAll => hide_note_windows(cx),
        TrayCommand::Settings => views::settings::open_settings_window(cx),
        TrayCommand::Quit => quit(cx),
    }
}

fn handle_hotkey(action: HotkeyAction, cx: &mut App) {
    match action {
        HotkeyAction::NewNote => views::notepad::open_quick_note_window(None, cx),
        HotkeyAction::ToggleMain => toggle_main_window(cx),
        HotkeyAction::ToggleNotes => toggle_note_windows(cx),
    }
}

fn handle_instance_message(message: InstanceMessage, reloaded: &mut bool, cx: &mut App) {
    match message {
        InstanceMessage::Activate => {
            *reloaded = false;
            views::main_window::open_or_focus_main_window(cx);
        }
        InstanceMessage::NewNote => {
            *reloaded = false;
            views::notepad::open_quick_note_window(None, cx);
        }
        InstanceMessage::OpenFile(path) => {
            *reloaded = false;
            open_file(&path, cx);
        }
        InstanceMessage::Reload => {
            ensure_reloaded(reloaded, cx);
        }
        InstanceMessage::OpenTile(id) => {
            if let Some(id) = parse_note_id(&id, "open_tile") {
                open_tile_from_elsewhere(id, reloaded, cx);
            }
        }
        InstanceMessage::CloseTile(id) => {
            if let Some(id) = parse_note_id(&id, "close_tile") {
                close_tile_from_elsewhere(id, reloaded, cx);
            }
        }
        InstanceMessage::FocusNote(id) => {
            if let Some(id) = parse_note_id(&id, "focus_note") {
                focus_note_from_elsewhere(id, reloaded, cx);
            }
        }
        InstanceMessage::Quit => quit(cx),
    }
}

/// Reloads the library from disk at most once per consecutive run of external
/// IPC notifications in the same pump tick.
fn ensure_reloaded(reloaded: &mut bool, cx: &mut App) {
    if !*reloaded {
        reload_from_disk(cx);
        *reloaded = true;
    }
}

/// A note id sent by another process; malformed ones are logged and
/// dropped, never trusted.
fn parse_note_id(raw: &str, message: &str) -> Option<NoteId> {
    match raw.parse() {
        Ok(id) => Some(id),
        Err(error) => {
            tracing::warn!(message, id = raw, %error, "ignoring a message with a malformed note id");
            None
        }
    }
}

/// Picks up what another process (e.g. `floret-cli`) changed on disk.
fn reload_from_disk(cx: &mut App) -> bool {
    let state = FloretAppGlobal::state(cx);
    state.update(cx, |state, cx| state.reload_from_disk(cx))
}

/// Whether the (reloaded) library has `id`; logs the miss otherwise.
fn note_exists(id: NoteId, message: &str, cx: &App) -> bool {
    let exists = FloretAppGlobal::state(cx).read(cx).note(id).is_some();
    if !exists {
        tracing::warn!(message, %id, "ignoring a message for an unknown note");
    }
    exists
}

/// `OpenTile`: shows (and focuses) the note's tile, marking it open.
fn open_tile_from_elsewhere(id: NoteId, reloaded: &mut bool, cx: &mut App) {
    // Usually the sender marked the tile open, so the reload already asked
    // for it; opening again focuses it (or is ignored while it opens).
    ensure_reloaded(reloaded, cx);
    if note_exists(id, "open_tile", cx) {
        views::tile::open_tile_window(id, cx);
    }
}

/// `CloseTile`: closes the note's tile and marks it closed.
fn close_tile_from_elsewhere(id: NoteId, reloaded: &mut bool, cx: &mut App) {
    // A sender that marked it closed has it closed by the reload already.
    ensure_reloaded(reloaded, cx);
    let still_shown = FloretAppGlobal::state(cx)
        .read(cx)
        .windows
        .tile_windows
        .contains_key(&id);
    if still_shown {
        views::tile::close_tile_window(id, cx);
    }
}

/// `FocusNote`: selects the note in the main window and shows that window.
fn focus_note_from_elsewhere(id: NoteId, reloaded: &mut bool, cx: &mut App) {
    ensure_reloaded(reloaded, cx);
    if note_exists(id, "focus_note", cx) {
        show_in_main_window(id, cx);
    }
}

/// Selects the note in the main window and shows that window, clearing a search or
/// category filter that would hide it.
pub fn show_in_main_window(id: NoteId, cx: &mut App) {
    let state = FloretAppGlobal::state(cx);
    state.update(cx, |state, cx| {
        if !state.visible_notes().any(|note| note.id == id) {
            state.set_search_query("", cx);
            state.set_category_filter(CategoryFilter::All, cx);
        }
        state.set_active_note(Some(id), cx);
    });
    views::main_window::open_or_focus_main_window(cx);
}

/// Imports a Markdown file passed on the command line or forwarded by a
/// second launch, selects it and shows the main window.
pub fn open_file(path: &std::path::Path, cx: &mut App) {
    let state = FloretAppGlobal::state(cx);
    state.update(cx, |state, cx| state.import_markdown_file(path, cx));
    views::main_window::open_or_focus_main_window(cx);
}

/// Reopens the tiles that were open when the app last quit, without taking
/// focus. Returns how many tiles were requested.
pub fn restore_tiles(cx: &mut App) -> usize {
    let state = FloretAppGlobal::state(cx);
    let tiles: Vec<_> = state
        .read(cx)
        .notes()
        .iter()
        .filter(|note| note.tile_open)
        .map(|note| note.id)
        .collect();
    for &id in &tiles {
        views::tile::restore_tile_window(id, cx);
    }
    tiles.len()
}

/// Whether startup should open the main window. A hidden start (launch at
/// login) stays out of the way only while something else keeps the app
/// reachable: the tray icon or at least one restored tile. Otherwise the
/// user would be left with an invisible process.
pub fn should_open_main_window(hidden: bool, tray_active: bool, restored_tiles: usize) -> bool {
    !hidden || !(tray_active || restored_tiles > 0)
}

/// Reopens every note marked as a tile and brings note windows forward.
pub fn show_note_windows(cx: &mut App) {
    restore_tiles(cx);
    let state = FloretAppGlobal::state(cx);
    let windows: Vec<AnyWindowHandle> = {
        let windows = &state.read(cx).windows;
        windows
            .tile_windows
            .values()
            .chain(&windows.quick_note_windows)
            .copied()
            .collect()
    };
    for handle in windows {
        handle
            .update(cx, |_, window, _| window.activate_window())
            .ok();
    }
    set_notes_hidden(false, cx);
}

/// Hides the notes. Tiles close but stay marked open (their position and
/// inline edits saved first), so showing the notes or the next launch
/// reopens them; tiles skip the taskbar, so minimizing would strand them.
/// Quick notes are ordinary taskbar windows and are minimized instead:
/// closing one ends it.
///
/// Does nothing when no tray icon or main window could show them again:
/// with only tiles open, the app would be left without any window.
pub fn hide_note_windows(cx: &mut App) {
    let state = FloretAppGlobal::state(cx);
    let main_open = state.read(cx).windows.main_window.is_some();
    if !can_hide_notes(platform_runtime::tray_active(cx), main_open) {
        tracing::info!("notes not hidden: no tray icon or main window to bring them back");
        return;
    }
    views::tile::hide_tile_windows(cx);
    let quick_notes = state.read(cx).windows.quick_note_windows.clone();
    for handle in quick_notes {
        handle
            .update(cx, |_, window, _| window.minimize_window())
            .ok();
    }
    set_notes_hidden(true, cx);
}

/// Whether hiding the notes leaves a way to show them again.
fn can_hide_notes(tray_active: bool, main_window_open: bool) -> bool {
    tray_active || main_window_open
}

fn toggle_note_windows(cx: &mut App) {
    if notes_hidden(cx) {
        show_note_windows(cx);
    } else {
        hide_note_windows(cx);
    }
}

/// What the "toggle main window" shortcut does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MainWindowToggle {
    /// Open the main window or bring it to the front.
    Show,
    /// Close it to the tray, as its close button would.
    Close,
    /// Minimize it: closing would quit the app.
    Minimize,
}

/// The shortcut shows the main window unless it already has focus. Then it
/// hides it the way the close button would without quitting: closing to the
/// tray only when the tray is there and the user chose that behavior (see
/// [`should_quit_after_close`]); minimizing otherwise.
fn main_window_toggle(
    main_focused: bool,
    tray_active: bool,
    close_to_tray: bool,
) -> MainWindowToggle {
    if !main_focused {
        MainWindowToggle::Show
    } else if tray_active && close_to_tray {
        MainWindowToggle::Close
    } else {
        MainWindowToggle::Minimize
    }
}

/// Focuses the main window, or hides it when it already has focus.
fn toggle_main_window(cx: &mut App) {
    let state = FloretAppGlobal::state(cx);
    let main_window = state.read(cx).windows.main_window;
    let close_to_tray = state.read(cx).config().close_to_tray;
    let focused_main = main_window.filter(|handle| {
        handle
            .update(cx, |_, window, _| window.is_window_active())
            .unwrap_or(false)
    });
    let toggle = main_window_toggle(
        focused_main.is_some(),
        platform_runtime::tray_active(cx),
        close_to_tray,
    );
    match (toggle, focused_main) {
        (MainWindowToggle::Close, Some(handle)) => {
            handle
                .update(cx, |_, window, _| window.remove_window())
                .ok();
        }
        (MainWindowToggle::Minimize, Some(handle)) => {
            handle
                .update(cx, |_, window, _| window.minimize_window())
                .ok();
        }
        _ => views::main_window::open_or_focus_main_window(cx),
    }
}

/// Whether "show/hide notes" last hid them; a global so the shortcut toggles.
#[derive(Default)]
struct NotesHidden(bool);

impl gpui_kit::Global for NotesHidden {}

fn notes_hidden(cx: &App) -> bool {
    cx.try_global::<NotesHidden>()
        .is_some_and(|hidden| hidden.0)
}

fn set_notes_hidden(hidden: bool, cx: &mut App) {
    cx.set_global(NotesHidden(hidden));
}

#[cfg(test)]
mod tests {
    use gpui_kit::{OwnedMenuItem, TestAppContext};

    use super::*;
    use crate::actions::{SHORTCUTS, Scope};
    use crate::test_app::{self, TestApp};

    #[test]
    fn the_app_menu_shows_app_wide_shortcuts_and_ends_with_quit() {
        for locale in Locale::ALL {
            let mut last = None;
            for item in app_menu(locale).items {
                let MenuItem::Action { name, action, .. } = item else {
                    continue;
                };
                assert!(!name.trim().is_empty());
                // Any other action could not be handled without a window.
                assert!(
                    SHORTCUTS.iter().any(|shortcut| {
                        shortcut.scope == Scope::App && shortcut.action(0).name() == action.name()
                    }),
                    "{name}"
                );
                last = Some(action);
            }
            assert!(last.expect("an action").partial_eq(&Quit));
        }
    }

    #[gpui_kit::test]
    fn the_app_menu_follows_the_language(cx: &mut TestAppContext) {
        let app = TestApp::start(&["note"], cx);
        let quit_label = |cx: &mut TestAppContext| {
            let menus = cx.update(|cx| cx.get_menus()).unwrap_or_default();
            menus.first().and_then(|menu| match menu.items.last() {
                Some(OwnedMenuItem::Action { name, .. }) => Some(name.clone()),
                _ => None,
            })
        };
        let expected = |locale: Locale| {
            cfg!(target_os = "macos").then(|| locale.tr(TextKey::TrayQuit).to_owned())
        };
        assert_eq!(quit_label(cx), expected(Locale::English));

        app.state.update(cx, |state, cx| {
            let mut config = state.config().clone();
            config.locale = Some(Locale::TraditionalChinese);
            assert!(state.save_config(&config, cx));
        });
        assert_eq!(quit_label(cx), expected(Locale::TraditionalChinese));
    }

    #[gpui_kit::test]
    fn reopening_the_app_brings_the_main_window_back(cx: &mut TestAppContext) {
        // Clicked in the Dock before the app has finished starting.
        cx.update(reopen);

        let app = TestApp::start(&["note"], cx);
        let main_window = |cx: &mut TestAppContext| {
            app.state
                .read_with(cx, |state, _| state.windows.main_window)
        };
        cx.update(reopen);
        cx.run_until_parked();
        let window = main_window(cx).expect("the main window opened");

        cx.update(reopen);
        cx.run_until_parked();
        assert_eq!(main_window(cx), Some(window), "focused, not duplicated");

        // An open tile keeps the app running without a tray.
        app.open_tile(app.notes[0], cx);
        test_app::close(window, cx);
        assert_eq!(main_window(cx), None);
        cx.update(reopen);
        cx.run_until_parked();
        let window = main_window(cx).expect("opened although a tile is visible");

        cx.update(|cx| views::notepad::open_quick_note_window(None, cx));
        cx.run_until_parked();
        test_app::close(window, cx);
        cx.update(reopen);
        cx.run_until_parked();
        assert_eq!(main_window(cx), None, "the quick note stays in front");
    }

    #[test]
    fn closing_the_main_window_quits_unless_it_goes_to_the_tray() {
        let main = Some(WindowSlot::Main);
        assert!(!should_quit_after_close(main, true, true, true));
        // Without the tray, or without close-to-tray, closing it quits even
        // with tiles still open.
        assert!(should_quit_after_close(main, false, true, false));
        assert!(should_quit_after_close(main, true, false, false));
    }

    #[test]
    fn closing_another_window_quits_only_when_nothing_is_left() {
        for slot in [
            Some(WindowSlot::Settings),
            Some(WindowSlot::About),
            Some(WindowSlot::ColorEditor),
            Some(WindowSlot::QuickNote),
            Some(WindowSlot::Tile(NoteId::new())),
            // A window already handed off for closing (hidden tile, old
            // data folder's tile).
            None,
        ] {
            assert!(
                should_quit_after_close(slot, false, false, true),
                "{slot:?}"
            );
            assert!(
                !should_quit_after_close(slot, false, false, false),
                "{slot:?}"
            );
            assert!(
                !should_quit_after_close(slot, true, false, true),
                "{slot:?}"
            );
            assert!(!should_quit_after_close(slot, true, true, true), "{slot:?}");
        }
    }

    #[test]
    fn toggling_a_focused_main_window_never_quits() {
        use MainWindowToggle::*;
        for (tray, close_to_tray) in [(false, false), (false, true), (true, false), (true, true)] {
            assert_eq!(main_window_toggle(false, tray, close_to_tray), Show);
            let hide = main_window_toggle(true, tray, close_to_tray);
            // Closing is only safe where closing it by hand would not quit.
            assert_eq!(
                hide == Close,
                !should_quit_after_close(Some(WindowSlot::Main), tray, close_to_tray, false),
                "tray {tray}, close to tray {close_to_tray}"
            );
        }
        assert_eq!(main_window_toggle(true, true, true), Close);
        assert_eq!(main_window_toggle(true, true, false), Minimize);
        assert_eq!(main_window_toggle(true, false, true), Minimize);
        assert_eq!(main_window_toggle(true, false, false), Minimize);
    }

    #[test]
    fn notes_hide_only_when_something_can_show_them_again() {
        assert!(can_hide_notes(true, false));
        assert!(can_hide_notes(false, true));
        assert!(can_hide_notes(true, true));
        assert!(!can_hide_notes(false, false));
    }

    #[test]
    fn hidden_start_needs_a_way_back() {
        // A normal start always shows the main window.
        assert!(should_open_main_window(false, true, 3));
        assert!(should_open_main_window(false, false, 0));
        // Hidden: the tray or a restored tile keeps Floret reachable.
        assert!(!should_open_main_window(true, true, 0));
        assert!(!should_open_main_window(true, false, 2));
        assert!(!should_open_main_window(true, true, 1));
        // Nothing visible at all: fall back to the main window.
        assert!(should_open_main_window(true, false, 0));
    }
}
