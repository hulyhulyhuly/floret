//! Desktop tiles: a note shown in its own small window, like a sticky note on
//! the desktop.
//!
//! A tile is floral note paper (optionally translucent, see
//! `AppConfig::tile_opacity`) under a compact drag header: the live title,
//! an optional task progress badge, color dots, the window layer toggles
//! (always on top / pinned to the desktop), inline editing, "open in main
//! window", roll-up / shade mode (double-clicking the title or pressing
//! `ToggleTileShade`), and close. The body is rendered Markdown (tasks
//! clickable) or plain text, both selectable, and switches to an inline editor
//! on double click.
//!
//! Keyboard: the root carries [`TILE_CONTEXT`], plus [`TILE_VIEW_CONTEXT`]
//! while not editing; see [`crate::actions`] for the bindings. Shortcuts
//! need focus inside the tile, so the root takes focus when the tile opens
//! activated, when its window is activated with nothing focused, and when
//! the note is clicked.
//!
//! Lifecycle: geometry is saved shortly after every move or resize and again
//! when the window closes or the app quits. A tile left squeezed below the
//! unshaded minimum is rolled up or grown back once the resize has settled.
//! Closing a tile un-marks it (`Note::tile_open`); quitting and hiding the
//! notes keep it marked so it reopens at launch or when the notes are shown
//! ([`restore_tile_window`]).

use std::sync::Arc;
use std::time::Duration;

use floret_core::config::step_tile_opacity;
use floret_core::i18n::TextKey;
use floret_core::markdown::TaskProgress;
use floret_core::model::{Note, NoteColor, NoteGeometry, NoteId};
use floret_platform::window_ext::{self, WindowCapabilities, WindowHints, WindowLayer};
use gpui_kit::base::{Root, SelectableText};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{
    ActiveTheme as _, Selectable as _, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, AsyncWindowContext, Bounds, Context, Entity, FocusHandle,
    Focusable, InteractiveElement as _, IntoElement, KeyContext, MouseButton, MouseDownEvent,
    ParentElement as _, Pixels, Render, SharedString, Size, StatefulInteractiveElement as _,
    Styled as _, Subscription, Task, Window, WindowBackgroundAppearance, WindowBounds,
    WindowOptions, div, point, px, size,
};

use crate::actions::{
    CloseWindow, CopyMarkdown, DecreaseTileOpacity, DeleteActiveNote, EditInPlace,
    IncreaseTileOpacity, OpenInMainWindow, SetNoteColor, ShortcutId, StopEditing, TILE_CONTEXT,
    TILE_VIEW_CONTEXT, ToggleAlwaysOnTop, ToggleEditInPlace, TogglePinToDesktop,
    ToggleTileMarkdown, ToggleTileShade,
};
use crate::assets::Lucide;
use crate::markdown_plugins::{PreparedMarkdown, TaskToggleHandler};
use crate::state::{AppEvent, AppState, FloretAppGlobal, TileLayer, WindowSlot};
use crate::text::{AppText, tr, tr_app, tr_app_fmt};
use crate::theme::{NotePalette, note_palette_for, note_text_size, scaled_px, ui_rems};
use crate::views::editor::NoteEditorPane;
use crate::views::widgets::{
    color_dot, color_swatches, empty_state, show_window_toast, task_progress_badge, title_bar,
    title_bar_controls,
};
use crate::views::{
    TITLE_BAR_HEIGHT_AT_100, note_actions, open_in_slot_with, title_bar_window_options,
};

/// Geometry is written this long after the last move or resize.
const GEOMETRY_SAVE_DELAY: Duration = Duration::from_millis(600);
/// The smallest unshaded tile at 100 % UI scale.
const TILE_MIN_WIDTH: f32 = 200.;
const TILE_MIN_HEIGHT: f32 = 120.;
/// Outer `border_1()` on the tile root (1 px top + 1 px bottom), fixed pixels.
const TILE_BORDER_VERTICAL: f32 = 2.;
/// The header's own close button. macOS tiles close with the traffic
/// lights (the title bar keeps them), so a second close button would only
/// duplicate the red one.
const SHOW_CLOSE_BUTTON: bool = !cfg!(target_os = "macos");
/// gpui-component's title bar start padding, which does not scale: on macOS
/// it is the room the native traffic lights take.
const HEADER_START_PADDING: f32 = if cfg!(target_os = "macos") { 80. } else { 12. };
/// The width the header's title and controls want at 100 % UI scale before
/// the color dots fold into a menu. macOS has no close button on the right
/// (see [`SHOW_CLOSE_BUTTON`]).
const COMPACT_HEADER_CONTENT_WIDTH: f32 = if cfg!(target_os = "macos") {
    288.
} else {
    310.
};
/// Extra room the task progress pill wants at 100 % UI scale before the color
/// dots fold into a menu.
const COMPACT_HEADER_PROGRESS_WIDTH: f32 = 44.;

/// Below this tile width the color dots fold into a menu so the title keeps
/// some room. The controls (and optional task badge) grow with the UI scale
/// (`rem`); the start padding does not.
fn compact_header_width(rem: Pixels, has_tasks: bool) -> Pixels {
    let content = COMPACT_HEADER_CONTENT_WIDTH
        + if has_tasks {
            COMPACT_HEADER_PROGRESS_WIDTH
        } else {
            0.
        };
    px(HEADER_START_PADDING) + ui_rems(content).to_pixels(rem)
}

/// The window height of a rolled-up tile at `scale`: the scaled header bar
/// plus the 1 px top and bottom borders of the tile root.
fn shaded_tile_height(scale: f32) -> Pixels {
    scaled_px(TITLE_BAR_HEIGHT_AT_100, scale) + px(TILE_BORDER_VERTICAL)
}

/// The smallest unshaded tile at `scale`, so the header controls and body
/// stay reachable.
fn tile_unshaded_min_size(scale: f32) -> Size<Pixels> {
    size(
        scaled_px(TILE_MIN_WIDTH, scale),
        scaled_px(TILE_MIN_HEIGHT, scale),
    )
}

/// The minimum size passed to the OS when opening a tile.
///
/// The OS minimum is fixed for the window's lifetime (e.g. Windows
/// `WM_GETMINMAXINFO`), so its height must allow rolling the tile up to its
/// header bar; [`TILE_MIN_HEIGHT`] is enforced whenever the tile is unshaded.
fn tile_window_min_size(scale: f32) -> Size<Pixels> {
    size(scaled_px(TILE_MIN_WIDTH, scale), shaded_tile_height(scale))
}

/// Height to restore when unshading a tile with stored `stored_height`.
fn unshaded_tile_height(stored_height: f32, scale: f32) -> Pixels {
    px(stored_height).max(tile_unshaded_min_size(scale).height)
}

/// Target window size for a tile with stored (unshaded) `geometry`.
fn tile_window_size(geometry: NoteGeometry, shaded: bool, scale: f32) -> Size<Pixels> {
    let width = px(geometry.width).max(tile_unshaded_min_size(scale).width);
    let height = if shaded {
        shaded_tile_height(scale)
    } else {
        unshaded_tile_height(geometry.height, scale)
    };
    size(width, height)
}

/// Viewport size to adjust to after a UI-scale change: shaded tiles track the
/// scaled header height, while unshaded tiles grow to at least the scaled
/// unshaded minimum without shrinking a larger window.
fn fitted_tile_size(viewport: Size<Pixels>, shaded: bool, scale: f32) -> Size<Pixels> {
    let min = tile_unshaded_min_size(scale);
    let width = viewport.width.max(min.width);
    let height = if shaded {
        shaded_tile_height(scale)
    } else {
        viewport.height.max(min.height)
    };
    size(width, height)
}

/// Whether `current` differs enough from `target` to justify a window resize
/// (ignoring sub-pixel rounding on fractional DPI displays).
fn needs_resize(current: Size<Pixels>, target: Size<Pixels>) -> bool {
    (f32::from(current.width) - f32::from(target.width)).abs() > 1.
        || (f32::from(current.height) - f32::from(target.height)).abs() > 1.
}

/// Whether an unshaded tile at `window_height` is squeezed below its minimum,
/// which the OS allows because its minimum is the rolled-up height.
fn is_collapsed(window_height: f32, scale: f32) -> bool {
    window_height < f32::from(tile_unshaded_min_size(scale).height) - 2.
}

/// What to do with a tile the user left collapsed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CollapseFix {
    /// It was dragged to about the header height, which reads as rolling up.
    RollUp,
    /// Only part of the body was squeezed away: give the minimum back.
    Grow,
}

fn collapse_fix(window_height: f32, scale: f32) -> Option<CollapseFix> {
    let shaded = f32::from(shaded_tile_height(scale));
    let min = f32::from(tile_unshaded_min_size(scale).height);
    is_collapsed(window_height, scale).then(|| {
        if window_height <= (shaded + min) / 2. {
            CollapseFix::RollUp
        } else {
            CollapseFix::Grow
        }
    })
}

/// Geometry to persist for `note` when its window reports `window` bounds.
///
/// While shaded, `note.geometry_from_window` keeps the stored unshaded height
/// so moving or widening a rolled-up tile never clobbers it. While an
/// asynchronous unshade resize is still settling (`pending_unshade_height`),
/// that restored height is likewise protected against stale header-height
/// callbacks. A collapsed height is never stored as the unshaded one either.
fn persistable_geometry(
    note: &Note,
    window: NoteGeometry,
    pending_unshade_height: Option<f32>,
    scale: f32,
) -> NoteGeometry {
    if note.shaded {
        note.geometry_from_window(window)
    } else if let Some(height) = pending_unshade_height {
        NoteGeometry { height, ..window }
    } else if is_collapsed(window.height, scale) {
        NoteGeometry {
            height: note.geometry.height,
            ..window
        }
    } else {
        window
    }
}

/// Whether a bounds callback at `window_height` means the asynchronous unshade
/// resize away from `shaded_height` has landed.
fn unshade_resize_settled(window_height: f32, target_height: f32, shaded_height: f32) -> bool {
    window_height > shaded_height + 2. || (target_height - shaded_height).abs() <= 2.
}

/// Opacities at or above this count as opaque (slider rounding).
const OPAQUE_THRESHOLD: f32 = 0.995;
/// Windows raises a window when it is activated, so a tile pinned to the
/// desktop must be sent back down whenever it loses focus. Other platforms
/// keep the window level.
const REAPPLY_DESKTOP_LAYER_ON_BLUR: bool = cfg!(target_os = "windows");

/// Which window layer was last asked for, and whether it needs a second try.
#[derive(Debug, Default)]
struct LayerState {
    /// The layer last sent to the window, so hints are only re-sent on change.
    applied: Option<WindowLayer>,
    /// Applying `applied` failed once and has not been tried again.
    retry: bool,
}

impl LayerState {
    fn begin(&mut self, layer: WindowLayer) {
        self.applied = Some(layer);
        self.retry = false;
    }

    /// A failed attempt at `layer`; one that was itself a retry is final.
    fn failed(&mut self, layer: WindowLayer, was_retry: bool) {
        if !was_retry && self.applied == Some(layer) {
            self.retry = true;
        }
    }

    /// The layer to try again now, if any; asking uses the retry up.
    fn take_retry(&mut self) -> Option<WindowLayer> {
        std::mem::take(&mut self.retry)
            .then_some(self.applied)
            .flatten()
    }
}

/// Shows `note_id` as a tile, focusing it if it is already shown, and
/// remembers that it is open.
pub fn open_tile_window(note_id: NoteId, cx: &mut App) {
    open_tile(note_id, true, cx);
}

/// Reopens a tile at launch without stealing focus.
pub fn restore_tile_window(note_id: NoteId, cx: &mut App) {
    open_tile(note_id, false, cx);
}

fn open_tile(note_id: NoteId, activate: bool, cx: &mut App) {
    let state = FloretAppGlobal::state(cx);
    let (note, opacity, scale) = {
        let state = state.read(cx);
        let Some(note) = state.note(note_id) else {
            return;
        };
        let config = state.config();
        (note.clone(), config.tile_opacity, config.ui_scale)
    };
    let geometry = note.geometry.sanitized();
    let shaded = note.shaded;
    let initial_size = tile_window_size(geometry, shaded, scale);
    let min_size = tile_window_min_size(scale);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(tile_bounds(
            geometry,
            initial_size,
            scaled_px(TITLE_BAR_HEIGHT_AT_100, scale),
            cx,
        ))),
        window_min_size: Some(min_size),
        window_background: background_appearance(opacity),
        ..title_bar_window_options(scale)
    };
    // Unconditionally: a close that is still waiting to be saved must not win
    // over this. Nothing is written if the note is marked open already.
    state.update(cx, |state, cx| state.set_note_tile_open(note_id, true, cx));
    open_in_slot_with(
        WindowSlot::Tile(note_id),
        options,
        activate,
        cx,
        move |window, cx| {
            cx.new(|cx| {
                TileView::new(
                    note_id,
                    is_translucent(opacity),
                    shaded,
                    activate,
                    window,
                    cx,
                )
            })
        },
    );
}

/// Closes the tile of `note_id` (from another window) and remembers that it
/// is closed. The tile saves its geometry and inline edits as it goes.
pub fn close_tile_window(note_id: NoteId, cx: &mut App) {
    let state = FloretAppGlobal::state(cx);
    state.update(cx, |state, cx| state.set_note_tile_open(note_id, false, cx));
    let handle = state.read(cx).windows.tile_windows.get(&note_id).copied();
    if let Some(handle) = handle {
        handle
            .update(cx, |_, window, _| window.remove_window())
            .ok();
    }
}

/// Closes every tile but keeps them marked open (`Note::tile_open`), for
/// "hide notes": each saves its position and inline edits first, and
/// [`crate::commands::restore_tiles`] brings them back.
pub fn hide_tile_windows(cx: &mut App) {
    let state = FloretAppGlobal::state(cx);
    // Untracked at once, so showing the notes again can reopen them even
    // before GPUI reports these windows closed.
    let handles = state.update(cx, |state, _| state.windows.take_tiles());
    for handle in handles {
        handle
            .update(cx, |root, window, cx| {
                let tile = root
                    .downcast::<Root>()
                    .ok()
                    .and_then(|root| root.read(cx).view().clone().downcast::<TileView>().ok());
                if let Some(tile) = tile {
                    tile.update(cx, |tile, cx| tile.save_before_close(window, cx));
                }
                window.remove_window();
            })
            .ok();
    }
}

/// The saved bounds, or `tile_size` centered on the primary display when the
/// saved spot is on no display any more (a monitor was unplugged): the header
/// (`header_height` tall) must be reachable to drag the tile.
fn tile_bounds(
    geometry: NoteGeometry,
    tile_size: Size<Pixels>,
    header_height: Pixels,
    cx: &App,
) -> Bounds<Pixels> {
    let saved = Bounds::new(point(px(geometry.x), px(geometry.y)), tile_size);
    let header = Bounds::new(saved.origin, size(tile_size.width, header_height));
    let displays = cx.displays();
    let reachable = displays.is_empty()
        || displays
            .iter()
            .any(|display| display.bounds().intersects(&header));
    if reachable {
        saved
    } else {
        Bounds::centered(None, tile_size, cx)
    }
}

/// A window's current bounds in the form tiles persist them.
///
/// Uses the restorable bounds, the counterpart of
/// `WindowOptions::window_bounds`. `Window::bounds` is not: on Windows a
/// window with a custom title bar reports its client origin there, a few
/// pixels above where the same bounds would place it, so a tile would creep
/// upwards on every launch. Restorable bounds also skip maximization.
pub(crate) fn window_geometry(window: &Window) -> NoteGeometry {
    let bounds = window.window_bounds().get_bounds();
    NoteGeometry {
        x: f32::from(bounds.origin.x),
        y: f32::from(bounds.origin.y),
        width: f32::from(bounds.size.width),
        height: f32::from(bounds.size.height),
    }
}

fn is_translucent(opacity: f32) -> bool {
    opacity < OPAQUE_THRESHOLD
}

fn background_appearance(opacity: f32) -> WindowBackgroundAppearance {
    if is_translucent(opacity) {
        WindowBackgroundAppearance::Transparent
    } else {
        WindowBackgroundAppearance::Opaque
    }
}

pub struct TileView {
    app: Entity<AppState>,
    note_id: NoteId,
    capabilities: WindowCapabilities,
    layer: LayerState,
    /// Whether the window is currently sized for a rolled-up tile.
    applied_shaded: bool,
    /// Stored unshaded height while an asynchronous unshade resize is settling,
    /// preventing stale header-height callbacks from clobbering it.
    pending_unshade_height: Option<f32>,
    /// Whether the window currently paints a translucent background.
    translucent: bool,
    /// The OS window title (taskbar, Alt-Tab), kept equal to the note title.
    window_title: String,
    /// The note text `prepared` renders; shared with task-toggle handlers.
    source: Arc<str>,
    prepared: PreparedMarkdown,
    task_progress: TaskProgress,
    /// The inline editor while editing in place.
    editor: Option<Entity<NoteEditorPane>>,
    /// Bounds not yet written; flushed by the timer, on close and on quit.
    pending_geometry: Option<NoteGeometry>,
    save_geometry: Option<Task<()>>,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for TileView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl TileView {
    /// `translucent` and `shaded` are what the window was created with;
    /// `activate` whether it opens in front, ready for keyboard shortcuts.
    fn new(
        note_id: NoteId,
        translucent: bool,
        shaded: bool,
        activate: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let app = FloretAppGlobal::state(cx);
        let subscriptions = vec![
            // `render` picks up body changes; layer and title follow the note.
            cx.observe_in(&app, window, |this, _, window, cx| {
                this.sync_window(window, cx);
                cx.notify();
            }),
            cx.subscribe_in(&app, window, Self::on_app_event),
            cx.observe_window_bounds(window, |this, window, cx| {
                this.on_bounds_changed(window, cx);
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                this.on_activation_changed(window, cx);
            }),
            // Quitting keeps the tile marked open; only its position is due.
            cx.on_app_quit(|this, cx| {
                this.flush_geometry(cx);
                async {}
            }),
            cx.on_release(|this, cx| this.flush_geometry(cx)),
        ];
        // A close the user asked for (not quitting) un-marks the tile.
        let this = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            this.update(cx, |this, cx| this.before_close(window, cx))
                .ok();
            true
        });

        let prepared = PreparedMarkdown::new("", app.read(cx).store().data_dir());
        let focus_handle = cx.focus_handle();
        if activate {
            // The root is not in the element tree until the first frame.
            let focus_handle = focus_handle.clone();
            window.defer(cx, move |window, cx| window.focus(&focus_handle, cx));
        }
        let mut this = Self {
            app,
            note_id,
            capabilities: WindowCapabilities::current(),
            layer: LayerState::default(),
            applied_shaded: shaded,
            pending_unshade_height: None,
            translucent,
            window_title: String::new(),
            source: Arc::from(""),
            prepared,
            task_progress: TaskProgress::default(),
            editor: None,
            pending_geometry: None,
            save_geometry: None,
            focus_handle,
            _subscriptions: subscriptions,
        };
        this.refresh_source(cx);
        this.sync_window(window, cx);
        this.restyle_root(window, cx);
        // In case the opacity setting changed while the window was opening.
        this.sync_opacity(window, cx);
        this
    }

    // ----- Window state --------------------------------------------------

    /// Applies the note's layer, title and shade state to the native window.
    fn sync_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let untitled = tr(cx, TextKey::Untitled);
        let (layer, title, shaded, stored_height, scale) = {
            let state = self.app.read(cx);
            let Some(note) = state.note(self.note_id) else {
                return;
            };
            (
                TileLayer::of(note).window_layer(&self.capabilities),
                note.display_title(untitled),
                note.shaded,
                note.geometry.height,
                state.config().ui_scale,
            )
        };
        if self.layer.applied != Some(layer) {
            self.apply_layer(layer, false, window, cx);
        }
        if title != self.window_title {
            window.set_window_title(&title);
            self.window_title = title;
        }
        if shaded != self.applied_shaded {
            self.applied_shaded = shaded;
            if shaded {
                self.pending_unshade_height = None;
                if self.editor.is_some() {
                    self.stop_editing(window, cx);
                }
            }
            let min_width = tile_unshaded_min_size(scale).width;
            let width = window.viewport_size().width.max(min_width);
            let height = if shaded {
                shaded_tile_height(scale)
            } else {
                unshaded_tile_height(stored_height, scale)
            };
            if !shaded {
                self.pending_unshade_height = Some(f32::from(height));
            }
            window.resize(size(width, height));
        }
    }

    /// Applies `layer` to the native window right after the current update:
    /// the native calls make the system message the window synchronously,
    /// which GPUI cannot handle mid-update (see `floret_platform::window_ext`).
    fn apply_layer(
        &mut self,
        layer: WindowLayer,
        is_retry: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Remembered before applying: retrying on every notification would
        // only repeat a failure. One retry waits for the next activation.
        self.layer.begin(layer);
        let hints = WindowHints {
            layer,
            // Tiles live on the desktop, not in the taskbar (where supported).
            skip_taskbar: self.capabilities.skip_taskbar,
            click_through: false,
        };
        cx.spawn_in(window, async move |this, cx| {
            let failed = |cx: &mut AsyncWindowContext| {
                this.update(cx, |this, _| this.layer.failed(layer, is_retry))
                    .ok();
            };
            let handle = match cx.update(|window, _| window_ext::raw_handle(window)) {
                Ok(Ok(handle)) => handle,
                Ok(Err(error)) => {
                    tracing::warn!(%error, ?layer, "tile window has no native handle");
                    failed(cx);
                    return;
                }
                Err(_) => return, // The window closed meanwhile.
            };
            // SAFETY: GPUI destroys windows only on this thread, inside
            // updates, and nothing runs between taking the handle above and
            // this call, so the window is still alive.
            if let Err(error) = unsafe { window_ext::apply_hints_to_raw_handle(handle, &hints) } {
                tracing::warn!(%error, ?layer, "tile window hints not applied");
                failed(cx);
            }
        })
        .detach();
    }

    /// Follows `AppConfig::tile_opacity`: a translucent tile needs a
    /// transparent window and a Root that paints no opaque background.
    fn sync_opacity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let opacity = self.app.read(cx).config().tile_opacity;
        if is_translucent(opacity) == self.translucent {
            return;
        }
        self.translucent = is_translucent(opacity);
        window.set_background_appearance(background_appearance(opacity));
        self.restyle_root(window, cx);
    }

    /// Lets a translucent window show through the Root around this view,
    /// which otherwise paints an opaque theme background.
    fn restyle_root(&self, window: &mut Window, cx: &mut Context<Self>) {
        let translucent = self.translucent;
        // The Root does not exist yet while this view is being built, so
        // restyle it once the current update is over.
        window.defer(cx, move |window, cx| {
            let Some(Some(root)) = window.root::<Root>() else {
                return;
            };
            root.update(cx, |root, cx| {
                root.style().background = translucent.then(|| gpui_kit::transparent_black().into());
                cx.notify();
            });
        });
    }

    fn on_activation_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Activated through the native frame or the taskbar: nothing inside
        // has focus yet, so shortcuts would not reach the tile.
        if window.is_window_active() && window.focused(cx).is_none() {
            window.focus(&self.focus_handle, cx);
        }
        if let Some(layer) = self.layer.take_retry() {
            self.apply_layer(layer, true, window, cx);
        } else if REAPPLY_DESKTOP_LAYER_ON_BLUR
            && !window.is_window_active()
            && self.layer.applied == Some(WindowLayer::Desktop)
        {
            self.apply_layer(WindowLayer::Desktop, false, window, cx);
        }
    }

    fn on_app_event(
        &mut self,
        _: &Entity<AppState>,
        event: &AppEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            AppEvent::ConfigChanged => {
                self.sync_opacity(window, cx);
                self.fit_min_size(window, cx);
                // Locale changes rename "Untitled".
                self.window_title.clear();
                self.sync_window(window, cx);
                cx.notify();
            }
            AppEvent::Toast { message, is_error } if window.is_window_active() => {
                show_window_toast(message.clone(), *is_error, window, cx);
            }
            _ => {}
        }
    }

    /// Adjusts the tile for the current UI scale: shaded tiles track the
    /// scaled header height, while unshaded tiles grow to at least the scaled
    /// minimum size. The OS minimum is fixed when the window opens, so after
    /// zooming in a small tile could otherwise leave its header controls out
    /// of reach.
    fn fit_min_size(&self, window: &mut Window, cx: &App) {
        let state = self.app.read(cx);
        let scale = state.config().ui_scale;
        let shaded = state.note(self.note_id).is_some_and(|note| note.shaded);
        let viewport = window.viewport_size();
        let fitted = fitted_tile_size(viewport, shaded, scale);
        if needs_resize(viewport, fitted) {
            window.resize(fitted);
        }
    }

    // ----- Geometry ------------------------------------------------------

    fn on_bounds_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = window_geometry(window);
        let (stored, geometry, collapsed) = {
            let state = self.app.read(cx);
            let Some(note) = state.note(self.note_id) else {
                return;
            };
            let scale = state.config().ui_scale;
            if let Some(target_height) = self.pending_unshade_height {
                let shaded_height = f32::from(shaded_tile_height(scale));
                if note.shaded || unshade_resize_settled(raw.height, target_height, shaded_height) {
                    self.pending_unshade_height = None;
                }
            }
            let geometry = persistable_geometry(note, raw, self.pending_unshade_height, scale);
            let collapsed = !note.shaded
                && self.pending_unshade_height.is_none()
                && is_collapsed(raw.height, scale);
            (note.geometry, geometry, collapsed)
        };
        self.pending_geometry = (stored != geometry).then_some(geometry);
        if self.pending_geometry.is_none() && !collapsed {
            self.save_geometry = None;
            return;
        }
        // Restarted by every change, so it runs once a drag has come to rest.
        self.save_geometry = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(GEOMETRY_SAVE_DELAY).await;
            this.update_in(cx, |this, window, cx| {
                this.flush_geometry(cx);
                this.fix_collapsed(window, cx);
            })
            .ok();
        }));
    }

    /// Rolls up or grows back a tile the user resized below its minimum. Only
    /// called once the bounds have settled, so it does not fight the drag.
    fn fix_collapsed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_unshade_height.is_some() || self.is_shaded(cx) {
            return;
        }
        let scale = self.app.read(cx).config().ui_scale;
        let bounds = window_geometry(window);
        match collapse_fix(bounds.height, scale) {
            Some(CollapseFix::RollUp) => self.set_shaded(true, window, cx),
            Some(CollapseFix::Grow) => window.resize(size(
                window.viewport_size().width,
                tile_unshaded_min_size(scale).height,
            )),
            None => {}
        }
    }

    fn flush_geometry(&mut self, cx: &mut App) {
        self.save_geometry = None;
        let Some(geometry) = self.pending_geometry.take() else {
            return;
        };
        let note_id = self.note_id;
        self.app.update(cx, |state, cx| {
            state.update_note_geometry(note_id, geometry, cx);
        });
    }

    /// The user closed the window: keep its last position and edits, and
    /// stop reopening it at launch.
    fn before_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.save_before_close(window, cx);
        let note_id = self.note_id;
        self.app
            .update(cx, |state, cx| state.set_note_tile_open(note_id, false, cx));
    }

    /// Writes the window's last position and any inline edits now.
    fn save_before_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.on_bounds_changed(window, cx);
        self.flush_geometry(cx);
        self.flush_editor(cx);
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.before_close(window, cx);
        window.remove_window();
    }

    // ----- Content -------------------------------------------------------

    fn refresh_source(&mut self, cx: &App) {
        let state = self.app.read(cx);
        let Some(note) = state.note(self.note_id) else {
            return;
        };
        if *note.body != *self.source {
            self.source = Arc::from(note.body.as_str());
            self.prepared = PreparedMarkdown::new(&self.source, state.store().data_dir());
            self.task_progress = floret_core::markdown::task_progress(&self.source);
        }
    }

    fn is_shaded(&self, cx: &App) -> bool {
        self.app
            .read(cx)
            .note(self.note_id)
            .is_some_and(|note| note.shaded)
    }

    fn set_shaded(&mut self, shaded: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_shaded(cx) == shaded {
            return;
        }
        if shaded && self.editor.is_some() {
            self.stop_editing(window, cx);
        }
        // Persist current bounds before flipping the flag: shading records the
        // latest unshaded height, and unshading records any move or width
        // change made while rolled up (preserving its stored unshaded height).
        self.on_bounds_changed(window, cx);
        self.flush_geometry(cx);
        let note_id = self.note_id;
        self.app
            .update(cx, |state, cx| state.set_note_shaded(note_id, shaded, cx));
        self.sync_window(window, cx);
    }

    fn toggle_shaded(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = !self.is_shaded(cx);
        self.set_shaded(next, window, cx);
    }

    fn start_editing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editor.is_some() {
            return;
        }
        if self.is_shaded(cx) {
            self.set_shaded(false, window, cx);
            if self.is_shaded(cx) {
                return;
            }
        }
        let note_id = self.note_id;
        let editor = cx.new(|cx| {
            let mut pane = NoteEditorPane::new(Some(note_id), window, cx);
            pane.set_show_toolbar(false, cx);
            pane
        });
        editor.update(cx, |editor, cx| editor.focus(window, cx));
        self.editor = Some(editor);
        cx.notify();
    }

    fn stop_editing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.flush_editor(cx);
        if self.editor.take().is_some() {
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    fn flush_editor(&mut self, cx: &mut Context<Self>) {
        if let Some(editor) = &self.editor {
            editor.update(cx, |editor, cx| editor.flush(cx));
        }
    }

    fn toggle_editing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editor.is_some() {
            self.stop_editing(window, cx);
        } else {
            self.start_editing(window, cx);
        }
    }

    fn on_body_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Selectable text may keep the click to itself; the tile still
        // needs focus for its shortcuts.
        if !self.focus_handle.contains_focused(window, cx) {
            window.focus(&self.focus_handle, cx);
        }
        let double_click_edits = self.app.read(cx).config().tile_double_click_to_edit;
        if double_click_edits
            && event.button == MouseButton::Left
            && event.click_count == 2
            && self.editor.is_none()
        {
            self.start_editing(window, cx);
        }
    }

    fn open_in_main(&mut self, cx: &mut Context<Self>) {
        self.flush_editor(cx);
        let note_id = self.note_id;
        self.app.update(cx, |state, cx| {
            state.set_active_note(Some(note_id), cx);
            state.request(AppEvent::RequestOpenMain, cx);
        });
    }

    fn set_layer(&mut self, layer: TileLayer, cx: &mut Context<Self>) {
        let note_id = self.note_id;
        self.app
            .update(cx, |state, cx| state.set_note_layer(note_id, layer, cx));
    }

    /// Applies `toggle` to the note's layer if this desktop supports
    /// `supported`, and explains why nothing happens otherwise.
    fn toggle_layer(
        &mut self,
        supported: bool,
        toggle: fn(TileLayer) -> TileLayer,
        cx: &mut Context<Self>,
    ) {
        if !supported {
            let message = tr_app(cx, AppText::TileLayersUnavailable);
            self.app
                .update(cx, |state, cx| state.toast(message, false, cx));
            return;
        }
        let Some(layer) = self.app.read(cx).note(self.note_id).map(TileLayer::of) else {
            return;
        };
        self.set_layer(toggle(layer), cx);
    }

    // ----- Keyboard actions ----------------------------------------------

    fn on_edit_in_place(&mut self, _: &EditInPlace, window: &mut Window, cx: &mut Context<Self>) {
        self.start_editing(window, cx);
    }

    fn on_toggle_edit(
        &mut self,
        _: &ToggleEditInPlace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_editing(window, cx);
    }

    /// Escape reaches the tile only after the editor's text field and find
    /// bar passed it on; while not editing it belongs to whoever is next.
    fn on_stop_editing(&mut self, _: &StopEditing, window: &mut Window, cx: &mut Context<Self>) {
        if self.editor.is_some() {
            self.stop_editing(window, cx);
        } else {
            cx.propagate();
        }
    }

    fn on_close(&mut self, _: &CloseWindow, window: &mut Window, cx: &mut Context<Self>) {
        self.close(window, cx);
    }

    fn on_open_in_main(&mut self, _: &OpenInMainWindow, _: &mut Window, cx: &mut Context<Self>) {
        self.open_in_main(cx);
    }

    fn on_toggle_shade(
        &mut self,
        _: &ToggleTileShade,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_shaded(window, cx);
    }

    fn on_toggle_on_top(&mut self, _: &ToggleAlwaysOnTop, _: &mut Window, cx: &mut Context<Self>) {
        let supported = self.capabilities.always_on_top;
        self.toggle_layer(supported, TileLayer::toggle_on_top, cx);
    }

    fn on_toggle_desktop(
        &mut self,
        _: &TogglePinToDesktop,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let supported = self.capabilities.desktop_layer;
        self.toggle_layer(supported, TileLayer::toggle_desktop, cx);
    }

    fn on_copy(&mut self, _: &CopyMarkdown, _: &mut Window, cx: &mut Context<Self>) {
        let text = match &self.editor {
            Some(editor) => editor.read(cx).text(cx),
            None => SharedString::from(self.source.to_string()),
        };
        note_actions::copy_markdown(&text, cx);
    }

    fn on_delete(&mut self, _: &DeleteActiveNote, window: &mut Window, cx: &mut Context<Self>) {
        note_actions::confirm_delete_note(self.note_id, window, cx);
    }

    fn on_set_color(&mut self, action: &SetNoteColor, _: &mut Window, cx: &mut Context<Self>) {
        let note_id = self.note_id;
        self.app
            .update(cx, |state, cx| state.set_note_color(note_id, action.0, cx));
    }

    fn on_more_opaque(&mut self, _: &IncreaseTileOpacity, _: &mut Window, cx: &mut Context<Self>) {
        step_opacity(1, cx);
    }

    fn on_less_opaque(&mut self, _: &DecreaseTileOpacity, _: &mut Window, cx: &mut Context<Self>) {
        step_opacity(-1, cx);
    }

    fn on_toggle_markdown(
        &mut self,
        _: &ToggleTileMarkdown,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut config = self.app.read(cx).config().clone();
        config.tile_render_markdown = !config.tile_render_markdown;
        let message = tr_app(
            cx,
            if config.tile_render_markdown {
                AppText::TileMarkdownOn
            } else {
                AppText::TileMarkdownOff
            },
        );
        self.app.update(cx, |state, cx| {
            if state.save_config(&config, cx) {
                state.toast(message, false, cx);
            }
        });
    }

    // ----- Rendering -----------------------------------------------------

    fn render_header(
        &self,
        note: &Note,
        palette: &NotePalette,
        opacity: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let note_id = self.note_id;
        let current_color = note.color;
        let layer = TileLayer::of(note);
        let shaded = note.shaded;
        let editing = self.editor.is_some();
        let progress = self.task_progress;
        let compact = window.viewport_size().width
            < compact_header_width(cx.theme().font_size, progress.has_tasks());
        let title = note.display_title(tr(cx, TextKey::Untitled));
        let set_color = move |color: NoteColor, cx: &mut App| {
            let state = FloretAppGlobal::state(cx);
            state.update(cx, |state, cx| state.set_note_color(note_id, color, cx));
        };

        let colors = if compact {
            Button::new("tile-color")
                .ghost()
                .xsmall()
                .child(color_dot(current_color, ui_rems(10.), cx))
                .tooltip(tr(cx, TextKey::ColorLabel))
                .dropdown_menu(move |menu, _, cx| {
                    NoteColor::ALL.into_iter().fold(menu, |menu, color| {
                        menu.item(
                            PopupMenuItem::new(tr(cx, TextKey::from(color)))
                                .checked(color == current_color)
                                .on_click(move |_, _, cx| set_color(color, cx)),
                        )
                    })
                })
                .into_any_element()
        } else {
            color_swatches(current_color, ui_rems(9.), cx, move |color, _, cx| {
                set_color(color, cx);
            })
            .into_any_element()
        };

        let tool = |id: &'static str, icon: Lucide, tooltip: SharedString| {
            Button::new(id).icon(icon).ghost().xsmall().tooltip(tooltip)
        };
        let separator = div()
            .flex_none()
            .w(px(1.))
            .h(ui_rems(14.))
            .mx_0p5()
            .bg(palette.border);

        // A touch more opaque than the paper so the header reads as a band.
        let header_bg = palette.header_bg.opacity((opacity + 0.15).min(1.0));
        title_bar()
            .window_controls(false)
            .when(shaded, |this| this.border_b_0())
            .bg(header_bg)
            .border_color(palette.border)
            .text_color(palette.foreground)
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .pr_1p5()
                    .gap_1p5()
                    .items_center()
                    .child(
                        div()
                            .id("tile-title")
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .font_semibold()
                            .text_color(palette.accent)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                                    if event.click_count == 2 {
                                        window.prevent_default();
                                        cx.stop_propagation();
                                        this.toggle_shaded(window, cx);
                                    }
                                }),
                            )
                            .child(title),
                    )
                    .when(progress.has_tasks(), |this| {
                        this.child(task_progress_badge(progress, palette, true, cx))
                    })
                    .child(
                        title_bar_controls()
                            .gap_0p5()
                            .child(colors)
                            .child(separator)
                            .when(self.capabilities.always_on_top, |this| {
                                this.child(
                                    tool(
                                        "tile-on-top",
                                        Lucide::BringToFront,
                                        ShortcutId::TileOnTop
                                            .hint(tr(cx, TextKey::AlwaysOnTop), cx),
                                    )
                                    .selected(layer == TileLayer::AlwaysOnTop)
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.set_layer(layer.toggle_on_top(), cx);
                                        },
                                    )),
                                )
                            })
                            .when(self.capabilities.desktop_layer, |this| {
                                this.child(
                                    tool(
                                        "tile-desktop",
                                        Lucide::SendToBack,
                                        ShortcutId::TileDesktop
                                            .hint(tr_app(cx, AppText::PinToDesktop), cx),
                                    )
                                    .selected(layer == TileLayer::Desktop)
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.set_layer(layer.toggle_desktop(), cx);
                                        },
                                    )),
                                )
                            })
                            .child(
                                tool(
                                    "tile-edit",
                                    if editing {
                                        Lucide::Check
                                    } else {
                                        Lucide::SquarePen
                                    },
                                    if editing {
                                        ShortcutId::TileStopEditing
                                            .hint(tr_app(cx, AppText::DoneEditing), cx)
                                    } else {
                                        ShortcutId::TileToggleEdit
                                            .hint(tr_app(cx, AppText::EditInPlace), cx)
                                    },
                                )
                                .selected(editing)
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.toggle_editing(window, cx);
                                    },
                                )),
                            )
                            .child(
                                tool(
                                    "tile-open-main",
                                    Lucide::AppWindow,
                                    ShortcutId::TileOpenMain
                                        .hint(tr_app(cx, AppText::OpenInMainWindow), cx),
                                )
                                .on_click(cx.listener(|this, _, _, cx| this.open_in_main(cx))),
                            )
                            .child(
                                tool(
                                    "tile-shade",
                                    if shaded {
                                        Lucide::ChevronDown
                                    } else {
                                        Lucide::ChevronUp
                                    },
                                    ShortcutId::TileShade.hint(
                                        tr_app(
                                            cx,
                                            if shaded {
                                                AppText::ExpandTile
                                            } else {
                                                AppText::RollUpTile
                                            },
                                        ),
                                        cx,
                                    ),
                                )
                                .selected(shaded)
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.toggle_shaded(window, cx);
                                    },
                                )),
                            )
                            .when(SHOW_CLOSE_BUTTON, |this| {
                                this.child(
                                    tool(
                                        "tile-close",
                                        Lucide::Close,
                                        ShortcutId::TileClose.hint(tr(cx, TextKey::CloseTile), cx),
                                    )
                                    .on_click(cx.listener(
                                        |this, _, window, cx| {
                                            this.close(window, cx);
                                        },
                                    )),
                                )
                            }),
                    ),
            )
    }

    fn render_body(&self, note: &Note, cx: &mut Context<Self>) -> AnyElement {
        if let Some(editor) = &self.editor {
            return div()
                .size_full()
                .px_1()
                .child(editor.clone())
                .into_any_element();
        }
        if note.body.trim().is_empty() {
            return empty_state(tr_app(cx, AppText::EmptyNote), cx).into_any_element();
        }
        let config = self.app.read(cx).config();
        let font_size = note_text_size(config);
        if config.tile_render_markdown {
            let note_id = self.note_id;
            // The text the clicked checkbox belongs to; see
            // `AppState::toggle_task_checkbox`.
            let shown = Arc::clone(&self.source);
            let on_toggle: TaskToggleHandler = Arc::new(move |task_index, _, cx| {
                let state = FloretAppGlobal::state(cx);
                let shown = shown.to_string();
                state.update(cx, |state, cx| {
                    state.toggle_task_checkbox(note_id, task_index, shown, cx);
                });
            });
            self.prepared
                .view("tile-preview", config.render_raw_html, Some(on_toggle))
                .scrollable(true)
                .size_full()
                .px_3()
                .py_2()
                .text_size(font_size)
                .into_any_element()
        } else {
            div()
                .id("tile-text")
                .size_full()
                .px_3()
                .py_2()
                .overflow_y_scroll()
                .text_size(font_size)
                .child(SelectableText::new("tile-text-body", note.body.clone()))
                .into_any_element()
        }
    }
}

impl Render for TileView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh_source(cx);
        let Some(note) = self.app.read(cx).note(self.note_id).cloned() else {
            // Deleted: `AppState` is closing this window.
            return div().into_any_element();
        };
        let palette = note_palette_for(note.color, cx);
        let opacity = if self.translucent {
            self.app.read(cx).config().tile_opacity
        } else {
            1.0
        };
        let editing = self.editor.is_some();
        let mut key_context = KeyContext::default();
        key_context.add(TILE_CONTEXT);
        if !editing {
            key_context.add(TILE_VIEW_CONTEXT);
        }

        v_flex()
            .id("tile")
            .key_context(key_context)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_edit_in_place))
            .on_action(cx.listener(Self::on_toggle_edit))
            .on_action(cx.listener(Self::on_stop_editing))
            .on_action(cx.listener(Self::on_close))
            .on_action(cx.listener(Self::on_open_in_main))
            .on_action(cx.listener(Self::on_toggle_shade))
            .on_action(cx.listener(Self::on_toggle_on_top))
            .on_action(cx.listener(Self::on_toggle_desktop))
            .on_action(cx.listener(Self::on_copy))
            .on_action(cx.listener(Self::on_delete))
            .on_action(cx.listener(Self::on_set_color))
            .on_action(cx.listener(Self::on_more_opaque))
            .on_action(cx.listener(Self::on_less_opaque))
            .on_action(cx.listener(Self::on_toggle_markdown))
            .size_full()
            .bg(palette.surface_bg.opacity(opacity))
            .text_color(palette.foreground)
            .border_1()
            .border_color(palette.border)
            .child(self.render_header(&note, &palette, opacity, window, cx))
            .when(!note.shaded, |this| {
                this.child(
                    div()
                        .id("tile-body")
                        .flex_1()
                        .min_h_0()
                        .when(!editing, |this| {
                            this.capture_any_mouse_down(cx.listener(Self::on_body_mouse_down))
                        })
                        .child(self.render_body(&note, cx)),
                )
            })
            .into_any_element()
    }
}

/// Moves the (shared) tile opacity setting by `steps` keyboard steps and
/// shows the result, also when it is already at a limit.
fn step_opacity(steps: i32, cx: &mut App) {
    let state = FloretAppGlobal::state(cx);
    let mut config = state.read(cx).config().clone();
    config.tile_opacity = step_tile_opacity(config.tile_opacity, steps);
    let percent = (config.tile_opacity * 100.).round();
    let message = tr_app_fmt(cx, AppText::TileOpacityChanged, &[("percent", &percent)]);
    state.update(cx, |state, cx| {
        if state.save_config(&config, cx) {
            state.toast(message, false, cx);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_full_opacity_keeps_an_opaque_window() {
        assert!(!is_translucent(1.0));
        assert!(!is_translucent(0.999));
        assert!(is_translucent(0.9));
        assert!(is_translucent(0.4));
        assert_eq!(
            background_appearance(1.0),
            WindowBackgroundAppearance::Opaque
        );
        assert_eq!(
            background_appearance(0.6),
            WindowBackgroundAppearance::Transparent
        );
    }

    #[test]
    fn compact_header_threshold_scales_all_but_the_start_padding() {
        // The thresholds the header was tuned with at 100 %.
        let at_100 = HEADER_START_PADDING + COMPACT_HEADER_CONTENT_WIDTH;
        assert_eq!(compact_header_width(px(16.), false), px(at_100));
        // At 150 % the controls need half as much room again; the traffic
        // light padding stays.
        let at_150 = HEADER_START_PADDING + COMPACT_HEADER_CONTENT_WIDTH * 1.5;
        assert_eq!(compact_header_width(px(24.), false), px(at_150));
        assert!(compact_header_width(px(12.), false) < px(at_100));
        // A task progress pill folds the swatches earlier so the title keeps room.
        assert_eq!(
            compact_header_width(px(16.), true),
            px(at_100 + COMPACT_HEADER_PROGRESS_WIDTH)
        );
        assert_eq!(
            compact_header_width(px(24.), true),
            px(HEADER_START_PADDING
                + (COMPACT_HEADER_CONTENT_WIDTH + COMPACT_HEADER_PROGRESS_WIDTH) * 1.5)
        );
    }

    #[test]
    fn tile_minimum_follows_the_ui_scale() {
        assert_eq!(tile_unshaded_min_size(1.0), size(px(200.), px(120.)));
        assert_eq!(tile_unshaded_min_size(1.5), size(px(300.), px(180.)));
        assert_eq!(
            tile_unshaded_min_size(f32::NAN),
            tile_unshaded_min_size(1.0)
        );

        // The OS window minimum allows shrinking down to the header bar so
        // rolling up a tile is never clamped by WM_GETMINMAXINFO.
        assert_eq!(tile_window_min_size(1.0), size(px(200.), px(36.)));
        assert_eq!(tile_window_min_size(1.5), size(px(300.), px(53.)));
        assert_eq!(tile_window_min_size(2.0), size(px(400.), px(70.)));
        assert_eq!(tile_window_min_size(0.75), size(px(150.), px(27.5)));
        assert_eq!(tile_window_min_size(f32::NAN), tile_window_min_size(1.0));
    }

    #[test]
    fn shaded_geometry_preserves_unshaded_height_and_unshading_restores_it() {
        let mut note = Note::new("- [x] done\n- [ ] left");
        note.geometry = NoteGeometry {
            x: 10.0,
            y: 20.0,
            width: 300.0,
            height: 240.0,
        };
        note.shaded = true;

        // Opening a persisted shaded tile uses the header-bar height.
        assert_eq!(
            tile_window_size(note.geometry, true, 1.0),
            size(px(300.), px(36.))
        );
        assert_eq!(
            tile_window_size(note.geometry, true, 1.5),
            size(px(300.), px(53.))
        );

        // Moving and widening while shaded updates x, y, width and keeps the
        // unshaded height intact.
        let moved_shaded = NoteGeometry {
            x: 80.0,
            y: 120.0,
            width: 360.0,
            height: 36.0,
        };
        let saved = persistable_geometry(&note, moved_shaded, None, 1.0);
        assert_eq!(
            saved,
            NoteGeometry {
                x: 80.0,
                y: 120.0,
                width: 360.0,
                height: 240.0,
            }
        );
        note.geometry = saved;

        // Unshading restores the stored height (clamped to unshaded minimum).
        assert_eq!(unshaded_tile_height(note.geometry.height, 1.0), px(240.));
        assert_eq!(
            tile_window_size(note.geometry, false, 1.0),
            size(px(360.), px(240.))
        );
        assert_eq!(unshaded_tile_height(80.0, 1.0), px(120.));
        assert_eq!(unshaded_tile_height(80.0, 1.5), px(180.));

        // While the async unshade resize is still settling, a stale callback
        // at header height cannot clobber the restored height.
        note.shaded = false;
        let shaded_h = f32::from(shaded_tile_height(1.0));
        assert!(!unshade_resize_settled(36.0, 240.0, shaded_h));
        assert_eq!(
            persistable_geometry(&note, moved_shaded, Some(240.0), 1.0),
            NoteGeometry {
                x: 80.0,
                y: 120.0,
                width: 360.0,
                height: 240.0,
            }
        );
        assert!(unshade_resize_settled(240.0, 240.0, shaded_h));
        let expanded = NoteGeometry {
            x: 80.0,
            y: 120.0,
            width: 360.0,
            height: 280.0,
        };
        assert_eq!(persistable_geometry(&note, expanded, None, 1.0), expanded);
    }

    #[test]
    fn a_collapsed_unshaded_tile_is_fixed_and_never_stored() {
        assert_eq!(collapse_fix(36.0, 1.0), Some(CollapseFix::RollUp));
        assert_eq!(collapse_fix(78.0, 1.0), Some(CollapseFix::RollUp));
        assert_eq!(collapse_fix(79.0, 1.0), Some(CollapseFix::Grow));
        assert_eq!(collapse_fix(117.0, 1.0), Some(CollapseFix::Grow));
        // Rounding at fractional DPI is not a collapse.
        assert_eq!(collapse_fix(119.0, 1.0), None);
        assert_eq!(collapse_fix(120.0, 1.0), None);
        // The thresholds follow the UI scale.
        assert_eq!(collapse_fix(53.0, 1.5), Some(CollapseFix::RollUp));
        assert_eq!(collapse_fix(150.0, 1.5), Some(CollapseFix::Grow));

        let mut note = Note::new("body");
        note.geometry.height = 240.0;
        let squeezed = NoteGeometry {
            x: 5.0,
            y: 6.0,
            width: 320.0,
            height: 36.0,
        };
        assert_eq!(
            persistable_geometry(&note, squeezed, None, 1.0),
            NoteGeometry {
                height: 240.0,
                ..squeezed
            }
        );
    }

    #[test]
    fn a_failed_layer_is_retried_once() {
        let mut layer = LayerState::default();
        assert_eq!(layer.take_retry(), None);

        layer.begin(WindowLayer::AlwaysOnTop);
        layer.failed(WindowLayer::AlwaysOnTop, false);
        assert_eq!(layer.take_retry(), Some(WindowLayer::AlwaysOnTop));
        layer.begin(WindowLayer::AlwaysOnTop);
        layer.failed(WindowLayer::AlwaysOnTop, true);
        assert_eq!(layer.take_retry(), None);

        // A late failure of a layer since replaced changes nothing.
        layer.begin(WindowLayer::Normal);
        layer.failed(WindowLayer::AlwaysOnTop, false);
        assert_eq!(layer.take_retry(), None);
    }

    #[test]
    fn fitted_tile_size_respects_shade_state_across_scale_changes() {
        // Shaded tiles follow the scaled header height on zoom in and zoom out,
        // never blowing up to the unshaded minimum height.
        assert_eq!(
            fitted_tile_size(size(px(300.), px(36.)), true, 1.5),
            size(px(300.), px(53.))
        );
        assert_eq!(
            fitted_tile_size(size(px(300.), px(53.)), true, 1.0),
            size(px(300.), px(36.))
        );
        assert_eq!(
            fitted_tile_size(size(px(220.), px(36.)), true, 1.5),
            size(px(300.), px(53.))
        );

        // Unshaded tiles grow to the scaled minimum without shrinking larger ones.
        assert_eq!(
            fitted_tile_size(size(px(220.), px(140.)), false, 1.5),
            size(px(300.), px(180.))
        );
        assert_eq!(
            fitted_tile_size(size(px(400.), px(300.)), false, 1.5),
            size(px(400.), px(300.))
        );

        // Sub-pixel rounding does not trigger spurious resizes.
        assert!(!needs_resize(
            size(px(300.), px(36.5)),
            size(px(300.), px(36.))
        ));
        assert!(needs_resize(
            size(px(300.), px(36.)),
            size(px(300.), px(39.4))
        ));
    }
}
