//! Desktop tiles: a note shown in its own small window.
//!
//! Wave 3A ships a minimal, complete tile — note paper colors, rendered or
//! plain Markdown, clickable tasks, remembered geometry, double click to
//! edit. Wave 3B owns the richer behavior (opacity, desktop layer, inline
//! editing).

use std::time::Duration;

use floret_core::i18n::TextKey;
use floret_core::model::{NoteGeometry, NoteId};
use floret_platform::window_ext::{NativeWindowExt as _, WindowHints, WindowLayer};
use gpui_kit::component::{StyledExt as _, TitleBar, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Bounds, ClickEvent, Context, Entity, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, Window, WindowBounds, WindowOptions, div, point, px, size,
};

use crate::markdown_plugins::{PreparedMarkdown, TaskToggleHandler};
use crate::state::{AppEvent, AppState, FloretAppGlobal, WindowSlot};
use crate::text::tr;
use crate::theme::note_palette_for;
use crate::views::open_in_slot;
use crate::views::widgets::color_dot;

/// Geometry is written this long after the last move or resize.
const GEOMETRY_SAVE_DELAY: Duration = Duration::from_millis(600);

/// Shows `note_id` as a tile (focusing it if already shown) and remembers
/// that it is open.
pub fn open_tile_window(note_id: NoteId, cx: &mut App) {
    let state = FloretAppGlobal::state(cx);
    let Some(note) = state.read(cx).note(note_id).cloned() else {
        return;
    };
    let geometry = note.geometry.sanitized();
    let bounds = Bounds::new(
        point(px(geometry.x), px(geometry.y)),
        size(px(geometry.width), px(geometry.height)),
    );
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(180.), px(120.))),
        ..TitleBar::window_options()
    };
    state.update(cx, |state, cx| state.set_note_tile_open(note_id, true, cx));
    open_in_slot(WindowSlot::Tile(note_id), options, cx, move |window, cx| {
        cx.new(|cx| TileView::new(note_id, window, cx))
    });
}

/// Keeps tiles out of the taskbar and, if asked, above other windows.
fn apply_tile_hints(always_on_top: bool, window: &mut Window) {
    let hints = WindowHints {
        layer: if always_on_top {
            WindowLayer::AlwaysOnTop
        } else {
            WindowLayer::Normal
        },
        skip_taskbar: true,
        click_through: false,
    };
    if let Err(error) = window.apply_hints(&hints) {
        tracing::warn!(%error, "tile window hints not applied");
    }
}

/// Closes the tile of `note_id` and remembers that it is closed.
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

pub struct TileView {
    app: Entity<AppState>,
    note_id: NoteId,
    always_on_top: bool,
    /// The OS window title (taskbar, Alt-Tab), kept equal to the note title.
    window_title: String,
    source: String,
    prepared: PreparedMarkdown,
    save_geometry: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl TileView {
    fn new(note_id: NoteId, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let app = FloretAppGlobal::state(cx);
        let always_on_top = app
            .read(cx)
            .note(note_id)
            .is_some_and(|note| note.always_on_top);
        apply_tile_hints(always_on_top, window);
        let subscriptions = vec![
            // `render` picks up body changes; window hints follow the note.
            cx.observe_in(&app, window, |this, app, window, cx| {
                let on_top = app
                    .read(cx)
                    .note(this.note_id)
                    .map(|note| note.always_on_top);
                if let Some(on_top) = on_top
                    && on_top != this.always_on_top
                {
                    this.always_on_top = on_top;
                    apply_tile_hints(on_top, window);
                }
                this.sync_window_title(window, cx);
                cx.notify();
            }),
            cx.observe_window_bounds(window, |this, window, cx| {
                this.schedule_geometry_save(window, cx);
            }),
        ];
        // A close the user asked for (not quitting) un-marks the tile.
        window.on_window_should_close(cx, move |_, cx| {
            let state = FloretAppGlobal::state(cx);
            state.update(cx, |state, cx| state.set_note_tile_open(note_id, false, cx));
            true
        });
        let mut this = Self {
            prepared: PreparedMarkdown::new("", app.read(cx).store().data_dir()),
            app,
            note_id,
            always_on_top,
            window_title: String::new(),
            source: String::new(),
            save_geometry: None,
            _subscriptions: subscriptions,
        };
        this.refresh_with(cx);
        this.sync_window_title(window, cx);
        this
    }

    fn sync_window_title(&mut self, window: &mut Window, cx: &App) {
        let Some(note) = self.app.read(cx).note(self.note_id) else {
            return;
        };
        let title = note.display_title(tr(cx, TextKey::Untitled));
        if title != self.window_title {
            window.set_window_title(&title);
            self.window_title = title;
        }
    }

    fn refresh_with(&mut self, cx: &App) {
        let state = self.app.read(cx);
        let Some(note) = state.note(self.note_id) else {
            return;
        };
        if note.body != self.source {
            self.source.clone_from(&note.body);
            self.prepared = PreparedMarkdown::new(&self.source, state.store().data_dir());
        }
    }

    fn schedule_geometry_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let bounds = window.bounds();
        let geometry = NoteGeometry {
            x: f32::from(bounds.origin.x),
            y: f32::from(bounds.origin.y),
            width: f32::from(bounds.size.width),
            height: f32::from(bounds.size.height),
        };
        let note_id = self.note_id;
        self.save_geometry = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(GEOMETRY_SAVE_DELAY).await;
            this.update(cx, |this, cx| {
                this.app.update(cx, |state, cx| {
                    state.update_note_geometry(note_id, geometry, cx);
                });
            })
            .ok();
        }));
    }

    fn on_double_click(&mut self, event: &ClickEvent, cx: &mut Context<Self>) {
        let double_click_edits = self.app.read(cx).config().tile_double_click_to_edit;
        if event.click_count() < 2 || !double_click_edits {
            return;
        }
        let note_id = self.note_id;
        self.app.update(cx, |state, cx| {
            state.set_active_note(Some(note_id), cx);
            state.request(AppEvent::RequestOpenMain, cx);
        });
    }
}

impl Render for TileView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh_with(cx);
        let state = self.app.read(cx);
        let Some(note) = state.note(self.note_id) else {
            // Deleted: `AppState::delete_note` is closing this window.
            return div().into_any_element();
        };
        let palette = note_palette_for(note.color, cx);
        let title = note.display_title(tr(cx, TextKey::Untitled));
        let render_markdown = state.config().tile_render_markdown;
        let raw_html = state.config().render_raw_html;
        let font_size = f32::from(state.config().font_size);
        let note_id = self.note_id;

        let content = if render_markdown {
            let on_toggle: TaskToggleHandler = std::sync::Arc::new(move |task_index, _, cx| {
                let state = FloretAppGlobal::state(cx);
                state.update(cx, |state, cx| {
                    state.toggle_task_checkbox(note_id, task_index, cx);
                });
            });
            self.prepared
                .view("tile-preview", raw_html, Some(on_toggle))
                .scrollable(true)
                .size_full()
                .px_3()
                .py_2()
                .text_size(px(font_size))
                .into_any_element()
        } else {
            div()
                .id("tile-text")
                .size_full()
                .px_3()
                .py_2()
                .overflow_y_scroll()
                .text_size(px(font_size))
                .whitespace_normal()
                .child(note.body.clone())
                .into_any_element()
        };

        v_flex()
            .id("tile")
            .size_full()
            .bg(palette.surface_bg)
            .text_color(palette.foreground)
            .border_1()
            .border_color(palette.border)
            .child(
                TitleBar::new()
                    .bg(palette.header_bg)
                    .border_color(palette.border)
                    .child(
                        h_flex()
                            .min_w_0()
                            .gap_2()
                            .items_center()
                            .child(color_dot(note.color, px(10.), cx))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .font_semibold()
                                    .text_color(palette.accent)
                                    .child(title),
                            ),
                    ),
            )
            .child(div().flex_1().min_h_0().child(content))
            .on_click(cx.listener(|this, event, _, cx| this.on_double_click(event, cx)))
            .into_any_element()
    }
}
