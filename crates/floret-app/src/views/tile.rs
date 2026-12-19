//! Desktop tiles: a note shown in its own small window, like a sticky note on
//! the desktop.
//!
//! A tile is floral note paper (optionally translucent, see
//! `AppConfig::tile_opacity`) under a compact drag header: the live title,
//! color dots, the window layer toggles (always on top / pinned to the
//! desktop), inline editing, "open in main window" and close. The body is
//! rendered Markdown (tasks clickable) or plain text, both selectable, and
//! switches to an inline editor on double click.
//!
//! Keyboard: the root carries [`TILE_CONTEXT`], plus [`TILE_VIEW_CONTEXT`]
//! while not editing; see [`crate::actions`] for the bindings. Shortcuts
//! need focus inside the tile, so the root takes focus when the tile opens
//! activated, when its window is activated with nothing focused, and when
//! the note is clicked.
//!
//! Lifecycle: geometry is saved shortly after every move or resize and again
//! when the window closes or the app quits. Closing a tile un-marks it
//! (`Note::tile_open`); quitting and hiding the notes keep it marked so it
//! reopens at launch or when the notes are shown ([`restore_tile_window`]).

use std::sync::Arc;
use std::time::Duration;

use floret_core::config::step_tile_opacity;
use floret_core::i18n::TextKey;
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
    AnyElement, App, AppContext as _, Bounds, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyContext, MouseButton, MouseDownEvent,
    ParentElement as _, Pixels, Render, SharedString, Size, StatefulInteractiveElement as _,
    Styled as _, Subscription, Task, Window, WindowBackgroundAppearance, WindowBounds,
    WindowOptions, div, point, px, size,
};

use crate::actions::{
    CloseWindow, CopyMarkdown, DecreaseTileOpacity, DeleteActiveNote, EditInPlace,
    IncreaseTileOpacity, OpenInMainWindow, SetNoteColor, ShortcutId, StopEditing, TILE_CONTEXT,
    TILE_VIEW_CONTEXT, ToggleAlwaysOnTop, ToggleEditInPlace, TogglePinToDesktop,
    ToggleTileMarkdown,
};
use crate::assets::Lucide;
use crate::markdown_plugins::{PreparedMarkdown, TaskToggleHandler};
use crate::state::{AppEvent, AppState, FloretAppGlobal, TileLayer, WindowSlot};
use crate::text::{AppText, tr, tr_app, tr_app_fmt};
use crate::theme::{NotePalette, note_palette_for, note_text_size, scaled_px, ui_rems};
use crate::views::editor::NoteEditorPane;
use crate::views::widgets::{
    color_dot, color_swatches, empty_state, show_window_toast, title_bar, title_bar_controls,
};
use crate::views::{
    TITLE_BAR_HEIGHT_AT_100, note_actions, open_in_slot_with, title_bar_window_options,
};

/// Geometry is written this long after the last move or resize.
const GEOMETRY_SAVE_DELAY: Duration = Duration::from_millis(600);
/// The smallest tile at 100 % UI scale.
const TILE_MIN_WIDTH: f32 = 200.;
const TILE_MIN_HEIGHT: f32 = 120.;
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
    266.
} else {
    288.
};

/// Below this tile width the color dots fold into a menu so the title keeps
/// some room. The controls grow with the UI scale (`rem`), the start padding
/// does not.
fn compact_header_width(rem: Pixels) -> Pixels {
    px(HEADER_START_PADDING) + ui_rems(COMPACT_HEADER_CONTENT_WIDTH).to_pixels(rem)
}

/// The smallest tile at `scale`, so the header controls stay reachable.
fn tile_min_size(scale: f32) -> Size<Pixels> {
    size(
        scaled_px(TILE_MIN_WIDTH, scale),
        scaled_px(TILE_MIN_HEIGHT, scale),
    )
}
/// Opacities at or above this count as opaque (slider rounding).
const OPAQUE_THRESHOLD: f32 = 0.995;
/// Windows raises a window when it is activated, so a tile pinned to the
/// desktop must be sent back down whenever it loses focus. Other platforms
/// keep the window level.
const REAPPLY_DESKTOP_LAYER_ON_BLUR: bool = cfg!(target_os = "windows");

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
    let min_size = tile_min_size(scale);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(tile_bounds(
            note.geometry.sanitized(),
            min_size,
            scaled_px(TITLE_BAR_HEIGHT_AT_100, scale),
            cx,
        ))),
        window_min_size: Some(min_size),
        window_background: background_appearance(opacity),
        ..title_bar_window_options(scale)
    };
    if !note.tile_open {
        state.update(cx, |state, cx| state.set_note_tile_open(note_id, true, cx));
    }
    open_in_slot_with(
        WindowSlot::Tile(note_id),
        options,
        activate,
        cx,
        move |window, cx| {
            cx.new(|cx| TileView::new(note_id, is_translucent(opacity), activate, window, cx))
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

/// The saved bounds, or the same size centered on the primary display when
/// the saved spot is on no display any more (a monitor was unplugged): the
/// header (`header_height` tall) must be reachable to drag the tile.
///
/// The saved size is kept as the user left it, but never below `min_size`:
/// a tile saved at a smaller UI scale grows to fit its scaled header.
fn tile_bounds(
    geometry: NoteGeometry,
    min_size: Size<Pixels>,
    header_height: Pixels,
    cx: &App,
) -> Bounds<Pixels> {
    let tile_size = size(
        px(geometry.width).max(min_size.width),
        px(geometry.height).max(min_size.height),
    );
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
    /// The native layer last applied, so hints are only re-sent on change.
    applied_layer: Option<WindowLayer>,
    /// Whether the window currently paints a translucent background.
    translucent: bool,
    /// The OS window title (taskbar, Alt-Tab), kept equal to the note title.
    window_title: String,
    /// The note text `prepared` renders; shared with task-toggle handlers.
    source: Arc<str>,
    prepared: PreparedMarkdown,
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
    /// `translucent` is what the window was created with; `activate`
    /// whether it opens in front, ready for keyboard shortcuts.
    fn new(
        note_id: NoteId,
        translucent: bool,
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
            applied_layer: None,
            translucent,
            window_title: String::new(),
            source: Arc::from(""),
            prepared,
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

    /// Applies the note's layer and title to the native window.
    fn sync_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(note) = self.app.read(cx).note(self.note_id) else {
            return;
        };
        let layer = TileLayer::of(note).window_layer(&self.capabilities);
        let title = note.display_title(tr(cx, TextKey::Untitled));
        if self.applied_layer != Some(layer) {
            self.apply_layer(layer, window, cx);
        }
        if title != self.window_title {
            window.set_window_title(&title);
            self.window_title = title;
        }
    }

    /// Applies `layer` to the native window right after the current update:
    /// the native calls make the system message the window synchronously,
    /// which GPUI cannot handle mid-update (see `floret_platform::window_ext`).
    fn apply_layer(&mut self, layer: WindowLayer, window: &mut Window, cx: &mut Context<Self>) {
        // Remembered even if applying fails: retrying on every notification
        // would only repeat the failure.
        self.applied_layer = Some(layer);
        let hints = WindowHints {
            layer,
            // Tiles live on the desktop, not in the taskbar (where supported).
            skip_taskbar: self.capabilities.skip_taskbar,
            click_through: false,
        };
        cx.spawn_in(window, async move |_, cx| {
            let handle = match cx.update(|window, _| window_ext::raw_handle(window)) {
                Ok(Ok(handle)) => handle,
                Ok(Err(error)) => {
                    tracing::warn!(%error, ?layer, "tile window has no native handle");
                    return;
                }
                Err(_) => return, // The window closed meanwhile.
            };
            // SAFETY: GPUI destroys windows only on this thread, inside
            // updates, and nothing runs between taking the handle above and
            // this call, so the window is still alive.
            if let Err(error) = unsafe { window_ext::apply_hints_to_raw_handle(handle, &hints) } {
                tracing::warn!(%error, ?layer, "tile window hints not applied");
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
        if REAPPLY_DESKTOP_LAYER_ON_BLUR
            && !window.is_window_active()
            && self.applied_layer == Some(WindowLayer::Desktop)
        {
            self.apply_layer(WindowLayer::Desktop, window, cx);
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

    /// Grows the tile to the minimum size of the current UI scale. The OS
    /// minimum is fixed when the window opens, so after zooming in a small
    /// tile could otherwise leave its header controls out of reach.
    fn fit_min_size(&self, window: &mut Window, cx: &App) {
        let min = tile_min_size(self.app.read(cx).config().ui_scale);
        let viewport = window.viewport_size();
        let fitted = size(
            viewport.width.max(min.width),
            viewport.height.max(min.height),
        );
        if fitted != viewport {
            window.resize(fitted);
        }
    }

    // ----- Geometry ------------------------------------------------------

    fn on_bounds_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let geometry = window_geometry(window);
        let stored = self
            .app
            .read(cx)
            .note(self.note_id)
            .map(|note| note.geometry);
        if stored == Some(geometry) {
            self.pending_geometry = None;
            self.save_geometry = None;
            return;
        }
        self.pending_geometry = Some(geometry);
        self.save_geometry = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(GEOMETRY_SAVE_DELAY).await;
            this.update(cx, |this, cx| this.flush_geometry(cx)).ok();
        }));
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
        }
    }

    fn start_editing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editor.is_some() {
            return;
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
        let editing = self.editor.is_some();
        let compact = window.viewport_size().width < compact_header_width(cx.theme().font_size);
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
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .font_semibold()
                            .text_color(palette.accent)
                            .child(title),
                    )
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
            // Deleted: `AppState::delete_note` is closing this window.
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
            .child(
                div()
                    .id("tile-body")
                    .flex_1()
                    .min_h_0()
                    .when(!editing, |this| {
                        this.capture_any_mouse_down(cx.listener(Self::on_body_mouse_down))
                    })
                    .child(self.render_body(&note, cx)),
            )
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
        let at_100 = if cfg!(target_os = "macos") {
            346.
        } else {
            300.
        };
        assert_eq!(compact_header_width(px(16.)), px(at_100));
        // At 150 % the controls need half as much room again; the traffic
        // light padding stays.
        let at_150 = HEADER_START_PADDING + COMPACT_HEADER_CONTENT_WIDTH * 1.5;
        assert_eq!(compact_header_width(px(24.)), px(at_150));
        assert!(compact_header_width(px(12.)) < px(at_100));
    }

    #[test]
    fn tile_minimum_follows_the_ui_scale() {
        assert_eq!(tile_min_size(1.0), size(px(200.), px(120.)));
        assert_eq!(tile_min_size(1.5), size(px(300.), px(180.)));
        assert_eq!(tile_min_size(f32::NAN), tile_min_size(1.0));
    }
}
