//! The app without an operating system, for tests of real windows.
//!
//! GPUI's test platform lays out and drives windows headlessly, so a test can
//! open a view, type into it and check what reaches the disk. Tray, hotkeys,
//! file watcher and single-instance handling are absent, which
//! [`crate::platform_runtime`] treats like a desktop that offers none of them.
//!
//! Use it for behavior that only exists in a window: between a view and the
//! state (what happens to typed text when a window closes), under the pointer,
//! and in the layout (what still fits into a narrow window; the platform's
//! stand-in font draws every character equally wide). Rules that can live in
//! GPUI-free code are tested there.

use std::time::Duration;

use floret_core::config::AppConfig;
use floret_core::i18n::Locale;
use floret_core::model::{NoteColor, NoteId};
use floret_core::storage::{AppDirs, DeleteMode, FsNoteStore, NoteStore as _};
use gpui_kit::base::Root;
use gpui_kit::{
    Action, AnyWindowHandle, AppContext as _, Bounds, Entity, Modifiers, Pixels, Point, Render,
    Size, TestAppContext, VisualTestContext,
};

use crate::state::{AppState, FloretAppGlobal, open_library};

pub struct TestApp {
    dirs: tempfile::TempDir,
    pub state: Entity<AppState>,
    /// The notes the app started with, in the order of their bodies.
    pub notes: Vec<NoteId>,
}

impl TestApp {
    /// Starts the app on a fresh data folder holding one note per body. The
    /// last one is the newest and therefore the active one.
    pub fn start(bodies: &[&str], cx: &mut TestAppContext) -> Self {
        let root = tempfile::tempdir().expect("temp dir");
        let dirs = AppDirs::rooted_at(root.path());
        let config = AppConfig {
            // Saves happen when a test asks for them, not by the clock.
            auto_save: false,
            locale: Some(Locale::English),
            ..AppConfig::default()
        };
        let mut library = open_library(&config, &dirs).expect("open the library");
        let notes = bodies
            .iter()
            .map(|body| {
                library
                    .create_note(body, "", NoteColor::Yellow)
                    .expect("create note")
                    .id
            })
            .collect();
        let state = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::actions::register_keybindings(cx);
            let state = cx.new(|_| AppState::new(dirs, config, Locale::English, library));
            cx.set_global(FloretAppGlobal {
                state: state.clone(),
            });
            crate::commands::install(&state, cx);
            // Without the part that would ask the network.
            crate::updates::install(cx);
            crate::integrations::testing::install(cx);
            state
        });
        Self {
            dirs: root,
            state,
            notes,
        }
    }

    /// Opens the main window.
    pub fn open_main(&self, cx: &mut TestAppContext) -> AnyWindowHandle {
        cx.update(crate::views::main_window::open_or_focus_main_window);
        cx.run_until_parked();
        self.state
            .read_with(cx, |state, _| state.windows.main_window)
            .expect("the main window opened")
    }

    /// Opens the note as a desktop tile.
    pub fn open_tile(&self, id: NoteId, cx: &mut TestAppContext) -> AnyWindowHandle {
        cx.update(|cx| crate::views::tile::open_tile_window(id, cx));
        cx.run_until_parked();
        self.state
            .read_with(cx, |state, _| state.windows.tile_windows.get(&id).copied())
            .expect("the tile opened")
    }

    /// Sets the UI scale, as the settings and the zoom shortcuts do.
    pub fn zoom(&self, ui_scale: f32, cx: &mut TestAppContext) {
        self.state.update(cx, |state, cx| {
            let config = AppConfig {
                ui_scale,
                ..state.config().clone()
            };
            assert!(state.save_config(&config, cx));
        });
        cx.run_until_parked();
    }

    /// Another process's view of the data folder.
    pub fn other_process(&self) -> FsNoteStore {
        FsNoteStore::open(AppDirs::rooted_at(self.dirs.path()).data_dir).expect("open store")
    }

    /// The note's text on disk.
    pub fn body_on_disk(&self, id: NoteId) -> String {
        self.other_process().load(id).expect("load note").body
    }

    /// The note's title override on disk.
    pub fn title_on_disk(&self, id: NoteId) -> Option<String> {
        self.other_process()
            .load(id)
            .expect("load note")
            .title_override
    }

    /// Makes every save fail (or work again), as while the data folder is
    /// being moved.
    pub fn refuse_saves(&self, refuse: bool, cx: &mut TestAppContext) {
        self.state.update(cx, |state, _| state.refuse_saves(refuse));
    }

    /// Edits a note the way another process does, and lets the app notice.
    pub fn edit_elsewhere(&self, id: NoteId, body: &str, cx: &mut TestAppContext) {
        self.other_process()
            .update_note::<floret_core::CoreError>(id, |note| {
                note.set_body(body);
                Ok(true)
            })
            .expect("edit elsewhere");
        self.reload(cx);
    }

    /// Deletes a note the way another process does, and lets the app notice.
    pub fn delete_elsewhere(&self, id: NoteId, cx: &mut TestAppContext) {
        self.other_process()
            .delete(id, DeleteMode::Permanent)
            .expect("delete elsewhere");
        self.reload(cx);
    }

    /// Lets the app notice what another process has done.
    pub fn reload(&self, cx: &mut TestAppContext) {
        self.state
            .update(cx, |state, cx| state.reload_from_disk(cx));
        cx.run_until_parked();
    }

    /// Lets `duration` pass, running the timers due in it.
    pub fn wait(&self, duration: Duration, cx: &mut TestAppContext) {
        cx.executor().advance_clock(duration);
        cx.run_until_parked();
    }
}

/// The view shown in `window`.
pub fn view<V: Render>(window: AnyWindowHandle, cx: &mut TestAppContext) -> Entity<V> {
    window
        .downcast::<Root>()
        .expect("windows are mounted in a Root")
        .read_with(cx, |root, _| root.view().clone())
        .expect("the window is open")
        .downcast::<V>()
        .expect("the window shows this view")
}

/// Runs `action` as if its shortcut was pressed, then types `text` into
/// whatever has the focus.
pub fn act_and_type(
    window: AnyWindowHandle,
    action: impl Action,
    text: &str,
    cx: &mut TestAppContext,
) {
    cx.dispatch_action(window, action);
    cx.run_until_parked();
    cx.simulate_input(window, text);
    cx.run_until_parked();
}

/// Gives `window` a size, as the user does by dragging its edge.
pub fn resize(window: AnyWindowHandle, to: Size<Pixels>, cx: &mut TestAppContext) {
    VisualTestContext::from_window(window, cx).simulate_resize(to);
    cx.run_until_parked();
}

/// Gives `window` the size it last asked for and returns it. An OS does so by
/// itself, the test platform only remembers the request.
pub fn grant_resize(window: AnyWindowHandle, cx: &mut TestAppContext) -> Size<Pixels> {
    let asked_for = cx
        .update_window(window, |_, window, _| window.window_bounds().get_bounds())
        .expect("the window is open")
        .size;
    resize(window, asked_for, cx);
    asked_for
}

/// Where the element carrying `debug_selector` was last drawn, if it was.
pub fn bounds(
    window: AnyWindowHandle,
    debug_selector: &'static str,
    cx: &mut TestAppContext,
) -> Option<Bounds<Pixels>> {
    VisualTestContext::from_window(window, cx).debug_bounds(debug_selector)
}

/// Moves the pointer, no button held, to `position` in the window.
pub fn point_at(window: AnyWindowHandle, position: Point<Pixels>, cx: &mut TestAppContext) {
    VisualTestContext::from_window(window, cx).simulate_mouse_move(
        position,
        None,
        Modifiers::none(),
    );
}

/// Moves the pointer to `position` in the window and clicks there.
pub fn click(window: AnyWindowHandle, position: Point<Pixels>, cx: &mut TestAppContext) {
    point_at(window, position, cx);
    VisualTestContext::from_window(window, cx).simulate_click(position, Modifiers::none());
}

/// Closes a window like its close button does.
pub fn close(window: AnyWindowHandle, cx: &mut TestAppContext) {
    cx.update_window(window, |_, window, _| window.remove_window())
        .expect("the window is open");
    cx.run_until_parked();
}
