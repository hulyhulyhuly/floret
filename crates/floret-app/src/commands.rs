//! App-wide commands: global action handlers, routing of window requests,
//! window lifecycle (close to tray / quit) and OS event dispatch.

use floret_platform::hotkey::HotkeyAction;
use floret_platform::single_instance::InstanceMessage;
use floret_platform::tray::TrayCommand;
use gpui_kit::{App, Entity};

use crate::actions::{NewNote, OpenAbout, OpenSettings, QuickNote, Quit};
use crate::platform_runtime::{self, PlatformEvent};
use crate::state::{AppEvent, AppState, FloretAppGlobal, WindowSlot};
use crate::views;

/// Wires everything that is not owned by a single window. Call once, after
/// the [`FloretAppGlobal`] is installed.
pub fn install(state: &Entity<AppState>, cx: &mut App) {
    register_global_actions(cx);
    route_window_requests(state, cx);
    install_window_lifecycle(cx);
}

/// Fallback handlers: actions bubble up from the focused window to these
/// unless a view handles them first.
fn register_global_actions(cx: &mut App) {
    cx.on_action(|_: &NewNote, cx| new_note_in_main_window(cx));
    cx.on_action(|_: &QuickNote, cx| views::notepad::open_quick_note_window(None, cx));
    cx.on_action(|_: &OpenSettings, cx| views::settings::open_settings_window(cx));
    cx.on_action(|_: &OpenAbout, cx| views::about::open_about_window(cx));
    cx.on_action(|_: &Quit, cx| quit(cx));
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
        AppEvent::NotesChanged
        | AppEvent::ActiveNoteChanged(_)
        | AppEvent::ConfigChanged
        | AppEvent::FlushEditors
        | AppEvent::Toast { .. } => {}
    })
    .detach();
}

/// GPUI keeps running with no windows (on Windows and Linux too), so the app
/// decides: closing the main window hides to the tray when configured and
/// possible, otherwise it quits; losing the last window without a tray quits.
fn install_window_lifecycle(cx: &mut App) {
    cx.on_window_closed(|cx, window_id| {
        let Some(state) = FloretAppGlobal::try_state(cx) else {
            return;
        };
        let slot = state.update(cx, |state, _| state.windows.forget(window_id));
        let tray = platform_runtime::tray_active(cx);
        let close_to_tray = state.read(cx).config().close_to_tray;
        let quit_now = match slot {
            Some(WindowSlot::Main) => !(close_to_tray && tray),
            _ => !tray && state.read(cx).windows.is_empty(),
        };
        if quit_now {
            quit(cx);
        }
    })
    .detach();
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

pub fn handle_platform_event(event: PlatformEvent, cx: &mut App) {
    tracing::debug!(?event, "platform event");
    match event {
        PlatformEvent::Tray(command) => handle_tray_command(command, cx),
        PlatformEvent::TrayActivated => views::main_window::open_or_focus_main_window(cx),
        PlatformEvent::Hotkey(action) => handle_hotkey(action, cx),
        PlatformEvent::Instance(message) => handle_instance_message(message, cx),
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

fn handle_instance_message(message: InstanceMessage, cx: &mut App) {
    match message {
        InstanceMessage::Activate => views::main_window::open_or_focus_main_window(cx),
        InstanceMessage::NewNote => views::notepad::open_quick_note_window(None, cx),
        InstanceMessage::OpenFile(path) => open_file(&path, cx),
    }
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
    let windows: Vec<_> = state.read(cx).windows.note_windows().collect();
    for handle in windows {
        handle
            .update(cx, |_, window, _| window.activate_window())
            .ok();
    }
    set_notes_hidden(false, cx);
}

/// Minimizes every tile and quick-note window (tiles stay marked open).
pub fn hide_note_windows(cx: &mut App) {
    let state = FloretAppGlobal::state(cx);
    let windows: Vec<_> = state.read(cx).windows.note_windows().collect();
    for handle in windows {
        handle
            .update(cx, |_, window, _| window.minimize_window())
            .ok();
    }
    set_notes_hidden(true, cx);
}

fn toggle_note_windows(cx: &mut App) {
    if notes_hidden(cx) {
        show_note_windows(cx);
    } else {
        hide_note_windows(cx);
    }
}

/// Focuses the main window, or closes it when it already has focus.
fn toggle_main_window(cx: &mut App) {
    let state = FloretAppGlobal::state(cx);
    let main_window = state.read(cx).windows.main_window;
    let active_main = main_window.filter(|handle| {
        handle
            .update(cx, |_, window, _| window.is_window_active())
            .unwrap_or(false)
    });
    match active_main {
        Some(handle) if platform_runtime::tray_active(cx) => {
            handle
                .update(cx, |_, window, _| window.remove_window())
                .ok();
        }
        Some(handle) => {
            handle
                .update(cx, |_, window, _| window.minimize_window())
                .ok();
        }
        None => views::main_window::open_or_focus_main_window(cx),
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
    use super::should_open_main_window;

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
