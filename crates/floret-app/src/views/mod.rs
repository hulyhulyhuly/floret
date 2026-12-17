//! Windows and the panes they are built from.
//!
//! Every window kind exposes one `open_*` function. They are idempotent: a
//! window that is already open is focused instead of duplicated (see
//! [`open_in_slot`]).

pub mod about;
pub mod editor;
pub mod main_window;
pub mod note_actions;
pub mod notepad;
pub mod preview;
pub mod settings;
pub mod shortcuts;
pub mod tile;
pub(crate) mod widgets;

use gpui_kit::{
    AnyWindowHandle, App, Bounds, Entity, Render, Size, Window, WindowBounds, WindowOptions, px,
    size,
};

use crate::state::{FloretAppGlobal, WindowSlot};

/// Opens a window into `slot`, or focuses the one already there.
///
/// GPUI opens windows asynchronously; the slot is reserved first so a second
/// request while the first is pending does nothing.
pub(crate) fn open_in_slot<V: Render + 'static>(
    slot: WindowSlot,
    options: WindowOptions,
    cx: &mut App,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V> + 'static,
) {
    open_in_slot_with(slot, options, true, cx, build);
}

/// [`open_in_slot`], optionally without activating the window (and the
/// app): restored desktop tiles must not steal focus at login.
pub(crate) fn open_in_slot_with<V: Render + 'static>(
    slot: WindowSlot,
    mut options: WindowOptions,
    activate: bool,
    cx: &mut App,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V> + 'static,
) {
    let state = FloretAppGlobal::state(cx);
    if let Some(handle) = state.read(cx).windows.get(slot) {
        if activate {
            focus_window(handle, cx);
        }
        return;
    }
    if !state.update(cx, |state, _| state.windows.begin_open(slot)) {
        return;
    }
    options.focus = activate;
    let task = gpui_kit::open_window(options, cx, build);
    cx.spawn(async move |cx| {
        let handle = match task.await {
            Ok((handle, _)) => Some(handle),
            Err(error) => {
                tracing::error!(?slot, %error, "failed to open window");
                None
            }
        };
        cx.update(|cx| {
            state.update(cx, |state, _| state.windows.finish_open(slot, handle));
            if let Some(handle) = handle
                && activate
            {
                focus_window(handle, cx);
            }
        });
    })
    .detach();
}

/// Brings a window to the front (and the app with it).
pub(crate) fn focus_window(handle: AnyWindowHandle, cx: &mut App) {
    cx.activate(true);
    handle
        .update(cx, |_, window, _| window.activate_window())
        .ok();
}

/// Options for a window with Floret's custom title bar, centered on the
/// primary display.
pub(crate) fn centered_window_options(
    width: f32,
    height: f32,
    min: Size<f32>,
    cx: &App,
) -> WindowOptions {
    let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(min.width), px(min.height))),
        ..gpui_kit::component::TitleBar::window_options()
    }
}
