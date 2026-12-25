//! Links between desktop tiles: an experiment, off by default
//! ([`AppConfig::tile_links`](floret_core::config::AppConfig::tile_links)).
//!
//! While it is on, a tile that is not rolled up ends with a strip: a handle, and a
//! chip for every note its own is linked with, which opens that note's tile.
//! Dragging the handle onto another tile links the note to that one; doing it
//! again takes the link back. Clicking the handle offers the tiles in a menu
//! instead. That works without a mouse, and where nothing tells what is under the
//! pointer outside of a window (Linux). The menu also gathers the tiles of all
//! linked notes next to this one.
//!
//! No lines cross the desktop. Instead, a tile gets a frame while it is linked with
//! the one in front, or with the one whose strip the pointer is on, and its chip
//! for that tile is marked, which also tells the direction.

use floret_core::i18n::TextKey;
use floret_core::links::{LinkDirection, linked_notes};
use floret_core::model::{Note, NoteId, NoteKind};
use floret_platform::placement::{self, ScreenRect};
use floret_platform::window_ext::{self, RawWindowHandle, WindowCapabilities};
use gpui_kit::base::Popup;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::{Icon, Selectable as _, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Anchor, AnyElement, App, AppContext as _, AsyncWindowContext, ClickEvent, Context, CursorStyle,
    DismissEvent, Div, Entity, Focusable as _, Global, InteractiveElement as _, IntoElement,
    MouseButton, MouseDownEvent, MouseExitEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _,
    Pixels, Point, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, Window, canvas, div, px,
};

use crate::assets::Lucide;
use crate::state::{AppState, FloretAppGlobal};
use crate::text::{AppText, tr, tr_app};
use crate::theme::{NotePalette, note_palette_for, ui_rems};
use crate::views::tile::{open_tile_window, restore_tile_window};

/// How far the pointer moves with the button held until it drags the handle.
/// Anything less is a click.
const DRAG_DISTANCE: f64 = 4.;
/// Sizes at 100 % UI scale.
const STRIP_HEIGHT: f32 = 26.;
const CHIP_TITLE_WIDTH: f32 = 120.;
/// Between tiles that have been gathered.
const TILE_GAP: f64 = 8.;
/// Titles are cut to this many characters in the menu, which does not do it.
const MENU_TITLE_CHARS: usize = 32;

/// Whether [`Window::is_window_hovered`] tells where the pointer is. On macOS it only
/// tells whether the window is in front. There, the window is told of the pointer
/// also when it is not, and that the pointer has left.
const KNOWS_HOVERED_WINDOW: bool = !cfg!(target_os = "macos");

/// What tiles have to know about each other to show links.
///
/// Not a part of [`AppState`]: it changes whenever the pointer crosses a strip,
/// and only tiles are to be drawn again for that.
#[derive(Default)]
pub(crate) struct TileLinks {
    drag: Option<LinkDrag>,
    /// The tile in front.
    active: Option<NoteId>,
    /// The tile whose strip the pointer is on.
    hovered: Option<NoteId>,
}

/// The handle of a tile being dragged.
#[derive(Clone, Copy, PartialEq, Eq)]
struct LinkDrag {
    source: NoteId,
    /// The other tile under the pointer.
    target: Option<NoteId>,
}

struct TileLinksGlobal(Entity<TileLinks>);

impl Global for TileLinksGlobal {}

impl TileLinks {
    /// The one that all tiles share.
    pub(crate) fn shared(cx: &mut App) -> Entity<Self> {
        if let Some(links) = cx.try_global::<TileLinksGlobal>() {
            return links.0.clone();
        }
        let links = cx.new(|_| Self::default());
        cx.set_global(TileLinksGlobal(links.clone()));
        links
    }

    /// The tile whose links are shown.
    fn shown(&self) -> Option<NoteId> {
        self.drag
            .map(|drag| drag.source)
            .or(self.hovered)
            .or(self.active)
    }

    fn set_drag(&mut self, drag: Option<LinkDrag>, cx: &mut Context<Self>) {
        if self.drag != drag {
            self.drag = drag;
            cx.notify();
        }
    }

    fn set_active(&mut self, id: NoteId, is_active: bool, cx: &mut Context<Self>) {
        if set_or_clear(&mut self.active, id, is_active) {
            cx.notify();
        }
    }

    fn set_hovered(&mut self, id: NoteId, is_hovered: bool, cx: &mut Context<Self>) {
        if set_or_clear(&mut self.hovered, id, is_hovered) {
            cx.notify();
        }
    }

    /// The tile of `id` closed.
    fn forget(&mut self, id: NoteId, cx: &mut Context<Self>) {
        self.set_active(id, false, cx);
        self.set_hovered(id, false, cx);
        if self.drag.is_some_and(|drag| drag.source == id) {
            self.set_drag(None, cx);
        }
    }
}

/// Puts `id` into `slot`, or takes it out if it is the one there. Returns
/// whether that changed anything.
fn set_or_clear(slot: &mut Option<NoteId>, id: NoteId, set: bool) -> bool {
    let is_there = *slot == Some(id);
    if is_there == set {
        return false;
    }
    *slot = set.then_some(id);
    true
}

/// The last press on the handle.
#[derive(Clone, Copy)]
struct Press {
    at: Point<Pixels>,
    /// The button has not been released yet.
    is_held: bool,
    /// The pointer went too far for a click.
    is_drag: bool,
    /// It closed the menu, so the click must not open that again.
    closed_menu: bool,
}

/// The strip at the bottom of a tile. Exists for every tile, also while it is
/// not shown.
pub(crate) struct LinkStrip {
    app: Entity<AppState>,
    links: Entity<TileLinks>,
    note_id: NoteId,
    can_drag: bool,
    press: Option<Press>,
    /// Finds out what is under the pointer; the next one replaces it.
    lookup: Option<Task<()>>,
    /// Gets Escape before anything else while the handle is dragged.
    escape: Option<Subscription>,
    menu: Option<(Entity<PopupMenu>, Subscription)>,
    _subscriptions: [Subscription; 2],
}

impl LinkStrip {
    pub(crate) fn new(note_id: NoteId, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subscriptions = [
            cx.observe_window_activation(window, |this, window, cx| {
                let is_active = window.is_window_active();
                let id = this.note_id;
                this.links
                    .update(cx, |links, cx| links.set_active(id, is_active, cx));
            }),
            cx.on_release(|this, cx| {
                let id = this.note_id;
                this.links.update(cx, |links, cx| links.forget(id, cx));
            }),
        ];
        Self {
            app: FloretAppGlobal::state(cx),
            links: TileLinks::shared(cx),
            note_id,
            can_drag: WindowCapabilities::current().window_at,
            press: None,
            lookup: None,
            escape: None,
            menu: None,
            _subscriptions: subscriptions,
        }
    }

    // ----- Dragging the handle -------------------------------------------

    fn on_press(&mut self, event: &MouseDownEvent, _: &mut Window, _: &mut Context<Self>) {
        if event.button == MouseButton::Left {
            self.press = Some(Press {
                at: event.position,
                is_held: true,
                is_drag: false,
                closed_menu: self.menu.is_some(),
            });
        }
    }

    /// Also called while the pointer is outside of the window, as long as the
    /// button that was pressed in it is held.
    fn on_pointer_moved(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(press) = self.press.as_mut().filter(|press| press.is_held) else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            // It was released where nobody could tell us.
            self.stop_dragging(cx);
            return;
        }
        if !self.can_drag {
            return;
        }
        if !press.is_drag {
            if (event.position - press.at).magnitude() < DRAG_DISTANCE {
                return;
            }
            press.is_drag = true;
            self.start_dragging(cx);
        }
        self.look_up(event.position, false, window, cx);
    }

    fn on_release(&mut self, event: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(press) = self.press.as_mut().filter(|press| press.is_held) else {
            return;
        };
        press.is_held = false;
        if press.is_drag {
            self.look_up(event.position, true, window, cx);
        }
    }

    fn start_dragging(&mut self, cx: &mut Context<Self>) {
        self.menu = None;
        let this = cx.weak_entity();
        self.escape = Some(cx.intercept_keystrokes(move |event, _, cx| {
            if event.keystroke.key == "escape" {
                this.update(cx, |this, cx| this.stop_dragging(cx)).ok();
                cx.stop_propagation();
            }
        }));
        let drag = LinkDrag {
            source: self.note_id,
            target: None,
        };
        self.links
            .update(cx, |links, cx| links.set_drag(Some(drag), cx));
        cx.notify();
    }

    fn stop_dragging(&mut self, cx: &mut Context<Self>) {
        if let Some(press) = &mut self.press {
            press.is_held = false;
        }
        self.lookup = None;
        self.escape = None;
        self.links.update(cx, |links, cx| links.set_drag(None, cx));
        cx.notify();
    }

    /// Finds the tile at `position`, seen from this window, and either marks it
    /// or, if the handle was dropped there, links it.
    fn look_up(
        &mut self,
        position: Point<Pixels>,
        is_dropped: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let note_id = self.note_id;
        self.lookup = Some(cx.spawn_in(window, async move |this, cx| {
            let tile = tile_at(position, note_id, cx);
            this.update(cx, |this, cx| {
                if is_dropped {
                    this.drop_on(tile, cx);
                } else {
                    this.drag_over(tile, cx);
                }
            })
            .ok();
        }));
    }

    fn drag_over(&mut self, tile: Option<NoteId>, cx: &mut Context<Self>) {
        let drag = LinkDrag {
            source: self.note_id,
            target: tile,
        };
        self.links
            .update(cx, |links, cx| links.set_drag(Some(drag), cx));
    }

    fn drop_on(&mut self, tile: Option<NoteId>, cx: &mut Context<Self>) {
        self.stop_dragging(cx);
        if let Some(target) = tile {
            toggle_link(self.note_id, target, cx);
        }
    }

    // ----- The menu ------------------------------------------------------

    fn on_click(&mut self, event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        let is_pointer = !matches!(event, ClickEvent::Keyboard(_));
        if is_pointer
            && self
                .press
                .is_some_and(|press| press.is_drag || press.closed_menu)
        {
            return;
        }
        let note_id = self.note_id;
        let menu = PopupMenu::build(window, cx, |menu, window, cx| {
            link_items(menu, note_id, window, cx)
        });
        menu.focus_handle(cx).focus(window, cx);
        let dismissed = cx.subscribe(&menu, |this, _, _: &DismissEvent, cx| {
            this.menu = None;
            cx.notify();
        });
        self.menu = Some((menu, dismissed));
        cx.notify();
    }

    // ----- Rendering -----------------------------------------------------

    fn render_handle(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let is_dragged = self.escape.is_some();
        let hint = if self.can_drag {
            AppText::LinkHandleHint
        } else {
            AppText::LinkHandleClickHint
        };
        let handle = div()
            .id("link-handle")
            .debug_selector(|| "link-handle".into())
            .capture_any_mouse_down(cx.listener(Self::on_press))
            .child(
                Button::new("link")
                    .icon(Icon::new(Lucide::Link))
                    .ghost()
                    .xsmall()
                    .selected(is_dragged || self.menu.is_some())
                    // A drag outside of the window shows the last cursor in it.
                    .when(self.can_drag, |this| this.cursor(CursorStyle::DragLink))
                    .accessibility_label(tr_app(cx, AppText::LinkTiles))
                    .when(!is_dragged && self.menu.is_none(), |this| {
                        this.tooltip(tr_app(cx, hint))
                    })
                    .on_click(cx.listener(Self::on_click)),
            );
        let popup = Popup::new("link-menu", handle)
            .flex_none()
            .anchor(Anchor::BottomLeft);
        match &self.menu {
            Some((menu, _)) => popup.content(menu.clone()),
            None => popup,
        }
    }

    /// A chip for each note linked with this one.
    fn render_chips(&self, cx: &App) -> Vec<AnyElement> {
        let untitled = tr(cx, TextKey::Untitled);
        let shown = self.links.read(cx).shown();
        linked_notes(self.app.read(cx).notes(), self.note_id)
            .into_iter()
            .enumerate()
            .map(|(index, linked)| {
                let id = linked.note.id;
                let arrow = match linked.direction {
                    LinkDirection::Outgoing => "→",
                    LinkDirection::Incoming => "←",
                    LinkDirection::Both => "↔",
                };
                let title = linked.note.display_title(untitled);
                let hint = match linked.label {
                    Some(label) => format!("{arrow} {label}: {title}"),
                    None => format!("{arrow} {title}"),
                };
                Button::new(("linked-note", index))
                    .debug_selector(move || format!("linked-note-{index}"))
                    .ghost()
                    .xsmall()
                    .flex_none()
                    .selected(shown == Some(id))
                    .accessibility_label(hint.clone())
                    .tooltip(hint)
                    .child(
                        h_flex().gap_1().child(arrow).child(
                            div()
                                .max_w(ui_rems(CHIP_TITLE_WIDTH))
                                .truncate()
                                .child(title),
                        ),
                    )
                    .on_click(move |_, _, cx| open_tile_window(id, cx))
                    .into_any_element()
            })
            .collect()
    }

    /// Listens to the pointer in the whole window and, while a button is held,
    /// outside of it: once pressed, the handle is dragged away from its strip.
    fn pointer_listeners(cx: &Context<Self>) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                window.on_mouse_event({
                    let this = this.clone();
                    move |event: &MouseMoveEvent, phase, window, cx| {
                        if phase.capture() {
                            this.update(cx, |this, cx| this.on_pointer_moved(event, window, cx))
                                .ok();
                        }
                    }
                });
                window.on_mouse_event({
                    let this = this.clone();
                    move |_: &MouseExitEvent, phase, _, cx| {
                        if phase.capture() {
                            this.update(cx, |this, cx| {
                                let id = this.note_id;
                                this.links
                                    .update(cx, |links, cx| links.set_hovered(id, false, cx));
                            })
                            .ok();
                        }
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase.capture() && event.button == MouseButton::Left {
                        this.update(cx, |this, cx| this.on_release(event, window, cx))
                            .ok();
                    }
                });
            },
        )
        .absolute()
        .size_0()
    }
}

impl Render for LinkStrip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let note_id = self.note_id;
        let is_window_hovered = window.is_window_hovered();
        if KNOWS_HOVERED_WINDOW && !is_window_hovered {
            // Nothing else reports it when the pointer leaves the strip and the
            // window at once.
            self.links
                .update(cx, |links, cx| links.set_hovered(note_id, false, cx));
        }
        let Some(note) = self.app.read(cx).note(note_id) else {
            return div().into_any_element();
        };
        let palette = note_palette_for(note.color, cx);
        let chips = self.render_chips(cx);
        let shows_hint = chips.is_empty() && self.can_drag && is_window_hovered;

        h_flex()
            .id("link-strip")
            .debug_selector(|| "link-strip".into())
            .flex_none()
            .w_full()
            .h(ui_rems(STRIP_HEIGHT))
            .px_1()
            .gap_0p5()
            .border_t_1()
            .border_color(palette.border)
            .text_xs()
            .text_color(palette.accent)
            .on_mouse_move(cx.listener(move |this, _: &MouseMoveEvent, window, cx| {
                let is_hovered = !KNOWS_HOVERED_WINDOW || window.is_window_hovered();
                this.links
                    .update(cx, |links, cx| links.set_hovered(note_id, is_hovered, cx));
            }))
            .on_hover(cx.listener(move |this, is_hovered: &bool, _, cx| {
                if !is_hovered {
                    this.links
                        .update(cx, |links, cx| links.set_hovered(note_id, false, cx));
                }
            }))
            .child(self.render_handle(cx))
            .when(shows_hint, |this| {
                this.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .opacity(0.7)
                        .child(tr_app(cx, AppText::LinkStripHint)),
                )
            })
            .child(
                h_flex()
                    .id("linked-notes")
                    .when(!shows_hint, |this| this.flex_1())
                    .min_w_0()
                    .gap_0p5()
                    .overflow_x_scroll()
                    .children(chips),
            )
            .child(Self::pointer_listeners(cx))
            .into_any_element()
    }
}

/// The tile in front at `position`, seen from the window of `source`, unless that
/// is the one of `source` itself.
///
/// Must run outside of updates; see [`window_ext::window_at`].
fn tile_at(position: Point<Pixels>, source: NoteId, cx: &mut AsyncWindowContext) -> Option<NoteId> {
    let (from, scale_factor, tiles) = cx
        .update(|window, cx| {
            let from = window_ext::raw_handle(window).ok()?;
            let state = FloretAppGlobal::state(cx).read(cx);
            let ids: Vec<_> = state.windows.tile_windows.keys().copied().collect();
            let tiles: Vec<_> = ids
                .into_iter()
                .filter(|id| *id != source)
                .filter_map(|id| Some((id, tile_handle(id, cx)?)))
                .collect();
            Some((from, window.scale_factor(), tiles))
        })
        .ok()??;
    let handles: Vec<_> = tiles.iter().map(|(_, handle)| *handle).collect();
    let position = (f32::from(position.x), f32::from(position.y));
    // SAFETY: GPUI destroys windows only on this thread, inside updates, and
    // nothing runs between taking the handles above and this call, so the windows
    // are still alive.
    let found = unsafe { window_ext::window_at(from, position, scale_factor, &handles) };
    match found {
        Ok(index) => index.map(|index| tiles[index].0),
        Err(error) => {
            tracing::warn!(%error, "cannot tell which tile the pointer is on");
            None
        }
    }
}

/// The window of an open tile, for what GPUI cannot do.
fn tile_handle(id: NoteId, cx: &mut App) -> Option<RawWindowHandle> {
    let state = FloretAppGlobal::state(cx).read(cx);
    let window = *state.windows.tile_windows.get(&id)?;
    let handle = window.update(cx, |_, window, _| window_ext::raw_handle(window));
    handle.ok()?.ok()
}

/// Puts the tiles of the notes linked with `source` next to its own, the one of
/// `window`, and opens those that are closed.
fn gather_linked_tiles(source: NoteId, window: &mut Window, cx: &mut App) {
    let state = FloretAppGlobal::state(cx);
    let linked: Vec<_> = linked_notes(state.read(cx).notes(), source)
        .into_iter()
        // Those pinned to the desktop stay behind other windows.
        .map(|linked| (linked.note.id, linked.note.kind != NoteKind::Tile))
        .collect();
    for (id, _) in &linked {
        if !state.read(cx).windows.tile_windows.contains_key(id) {
            // Not `open_tile_window`: on macOS its tile takes the focus later than
            // this one could take it back.
            restore_tile_window(*id, cx);
        }
    }
    window.activate_window();
    window
        .spawn(cx, async move |cx| {
            let handles = cx.update(|window, cx| {
                let source = window_ext::raw_handle(window).ok()?;
                let tiles: Vec<_> = linked
                    .into_iter()
                    .filter_map(|(id, raise)| Some((tile_handle(id, cx)?, raise)))
                    .collect();
                Some((source, tiles))
            });
            let Ok(Some((source, tiles))) = handles else {
                return;
            };
            // Twice, because a tile that comes from a screen with another scale
            // changes its size on the way.
            for _ in 0..2 {
                // SAFETY: as in `tile_at`: nothing runs in between that could close
                // one of the windows.
                if let Err(error) = unsafe { arrange_beside(source, &tiles) } {
                    tracing::warn!(%error, "could not gather the linked tiles");
                    return;
                }
            }
        })
        .detach();
}

/// Moves `tiles` next to `source`; with each comes whether to raise it.
///
/// Must run outside of updates; see [`placement`].
///
/// # Safety
///
/// As for [`placement::placement`], for all of the windows.
unsafe fn arrange_beside(
    source: RawWindowHandle,
    tiles: &[(RawWindowHandle, bool)],
) -> floret_platform::Result<()> {
    // SAFETY: forwarded from this function's own contract.
    let anchor = unsafe { placement::placement(source) }?;
    let sizes = tiles
        .iter()
        .map(|(tile, _)| {
            // SAFETY: as above.
            let ScreenRect { width, height, .. } = unsafe { placement::placement(*tile) }?.window;
            Ok((width, height))
        })
        .collect::<floret_platform::Result<Vec<_>>>()?;
    let gap = TILE_GAP * anchor.logical_pixel;
    let places = placement::beside(anchor.window, &sizes, anchor.screen, gap);
    for ((tile, raise), place) in tiles.iter().zip(places) {
        // SAFETY: as above.
        unsafe { placement::move_window(*tile, place, *raise) }?;
    }
    Ok(())
}

fn toggle_link(source: NoteId, target: NoteId, cx: &mut App) {
    let state = FloretAppGlobal::state(cx);
    state.update(cx, |state, cx| state.toggle_note_link(source, target, cx));
}

/// The notes that `source` links to, checked, and then the other tiles on the
/// desktop. Choosing one changes that.
fn link_items(menu: PopupMenu, source: NoteId, window: &Window, cx: &App) -> PopupMenu {
    let state = FloretAppGlobal::state(cx);
    let state = state.read(cx);
    let Some(note) = state.note(source) else {
        return menu;
    };
    let linked = note
        .links
        .iter()
        .filter_map(|link| state.note(link.target))
        .map(|note| (note, true));
    let others = state
        .notes()
        .iter()
        .filter(|other| other.id != source && !note.is_linked_to(other.id))
        .filter(|other| state.windows.tile_windows.contains_key(&other.id))
        .map(|note| (note, false));

    let untitled = tr(cx, TextKey::Untitled);
    let empty = menu
        .scrollable(true)
        // Menus keep 8 px off the window's edges and have a border.
        .max_h(window.viewport_size().height - px(18.));
    let can_gather =
        WindowCapabilities::current().placement && !linked_notes(state.notes(), source).is_empty();
    let menu = linked.chain(others).fold(empty, |menu, (note, is_linked)| {
        let target = note.id;
        menu.item(
            PopupMenuItem::new(shortened(&note.display_title(untitled)))
                .checked(is_linked)
                .on_click(move |_, _, cx| toggle_link(source, target, cx)),
        )
    });
    if menu.is_empty() {
        return menu.item(PopupMenuItem::new(tr_app(cx, AppText::NoTilesToLink)).disabled(true));
    }
    menu.when(can_gather, |menu| {
        menu.separator().item(
            PopupMenuItem::new(tr_app(cx, AppText::GatherTiles))
                .on_click(move |_, window, cx| gather_linked_tiles(source, window, cx)),
        )
    })
}

fn shortened(title: &str) -> SharedString {
    match title.char_indices().nth(MENU_TITLE_CHARS) {
        Some((end, _)) => format!("{}…", title[..end].trim_end()).into(),
        None => title.to_owned().into(),
    }
}

/// Why a tile has a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LinkFrame {
    /// It is linked with the tile whose links are shown.
    Linked,
    /// The handle of another tile is over it. Dropping it links the two or, if they
    /// are linked that way already, takes the link back.
    DropTarget { is_linked: bool },
}

impl LinkFrame {
    fn of(note: &Note, links: &TileLinks, state: &AppState) -> Option<Self> {
        if !state.config().tile_links {
            return None;
        }
        let other = state.note(links.shown()?)?;
        let is_linked = other.is_linked_to(note.id);
        if links.drag.is_some_and(|drag| drag.target == Some(note.id)) {
            return Some(Self::DropTarget { is_linked });
        }
        (other.id != note.id && (is_linked || note.is_linked_to(other.id))).then_some(Self::Linked)
    }
}

/// Drawn over the tile of `note` while its links have something to tell. Lets
/// the pointer through.
pub(crate) fn link_frame(note: &Note, palette: &NotePalette, cx: &App) -> Option<Div> {
    let links = cx.try_global::<TileLinksGlobal>()?.0.read(cx);
    let state = FloretAppGlobal::state(cx);
    let frame = LinkFrame::of(note, links, state.read(cx))?;
    let around = div()
        .absolute()
        .inset_0()
        .border_2()
        .border_color(palette.accent)
        .debug_selector(|| "link-frame".into());
    let LinkFrame::DropTarget { is_linked } = frame else {
        return Some(around);
    };
    let label = if is_linked {
        AppText::RemoveLink
    } else {
        AppText::LinkTiles
    };
    Some(
        around
            .flex()
            .items_center()
            .justify_center()
            .bg(palette.accent.opacity(0.12))
            .child(
                h_flex()
                    .gap_1()
                    .px_2()
                    .py_0p5()
                    .rounded_full()
                    .bg(palette.accent)
                    .text_color(palette.surface_bg)
                    .text_sm()
                    .child(Icon::new(Lucide::Link).small())
                    .child(tr_app(cx, label)),
            ),
    )
}

#[cfg(test)]
mod tests {
    use floret_core::config::AppConfig;
    use floret_core::storage::NoteStore as _;
    use gpui_kit::{AnyWindowHandle, Modifiers, TestAppContext, VisualTestContext, point};

    use super::*;
    use crate::actions::ToggleTileShade;
    use crate::test_app::{TestApp, bounds, click, close, view};
    use crate::views::tile::TileView;

    /// Anywhere but in the window that a drag started in.
    const OUTSIDE: Point<Pixels> = Point {
        x: px(-50.),
        y: px(-50.),
    };

    /// The app with the experiment switched on and a tile for each note.
    fn start(bodies: &[&str], cx: &mut TestAppContext) -> (TestApp, Vec<AnyWindowHandle>) {
        let app = TestApp::start(bodies, cx);
        switch_on(&app, cx);
        let tiles = app.notes.iter().map(|id| app.open_tile(*id, cx)).collect();
        (app, tiles)
    }

    fn switch_on(app: &TestApp, cx: &mut TestAppContext) {
        app.state.update(cx, |state, cx| {
            let config = AppConfig {
                tile_links: true,
                ..state.config().clone()
            };
            assert!(state.save_config(&config, cx));
        });
        cx.run_until_parked();
    }

    fn link(app: &TestApp, source: usize, target: usize, cx: &mut TestAppContext) {
        let (source, target) = (app.notes[source], app.notes[target]);
        app.state
            .update(cx, |state, cx| state.toggle_note_link(source, target, cx));
        cx.run_until_parked();
    }

    /// Which notes the one with this index links to, on the disk.
    fn linked_from(app: &TestApp, index: usize) -> Vec<usize> {
        let note = app.other_process().load(app.notes[index]).expect("load");
        let index_of = |id| app.notes.iter().position(|note| *note == id);
        note.links
            .iter()
            .map(|link| index_of(link.target).expect("one of the notes"))
            .collect()
    }

    fn frame(app: &TestApp, index: usize, cx: &mut TestAppContext) -> Option<LinkFrame> {
        let id = app.notes[index];
        cx.update(|cx| {
            let links = TileLinks::shared(cx);
            let state = app.state.read(cx);
            LinkFrame::of(state.note(id).expect("the note"), links.read(cx), state)
        })
    }

    fn strip(tile: AnyWindowHandle, cx: &mut TestAppContext) -> Entity<LinkStrip> {
        view::<TileView>(tile, cx).read_with(cx, |tile, _| tile.link_strip.clone())
    }

    fn has_menu(tile: AnyWindowHandle, cx: &mut TestAppContext) -> bool {
        strip(tile, cx).read_with(cx, |strip, _| strip.menu.is_some())
    }

    fn handle_position(tile: AnyWindowHandle, cx: &mut TestAppContext) -> Point<Pixels> {
        bounds(tile, "link-handle", cx).expect("drawn").center()
    }

    /// Presses the handle and moves the pointer out of the window, button held.
    /// Test windows have no place on a screen, so the strip is told which tile
    /// is there.
    fn drag(tile: AnyWindowHandle, over: Option<NoteId>, cx: &mut TestAppContext) {
        let strip = strip(tile, cx);
        // Also where the desktop does not allow it.
        strip.update(cx, |strip, _| strip.can_drag = true);
        let handle = handle_position(tile, cx);
        let mut window = VisualTestContext::from_window(tile, cx);
        window.simulate_mouse_down(handle, MouseButton::Left, Modifiers::none());
        window.simulate_mouse_move(OUTSIDE, MouseButton::Left, Modifiers::none());
        strip.update(cx, |strip, cx| strip.drag_over(over, cx));
        cx.run_until_parked();
    }

    fn release(tile: AnyWindowHandle, at: Point<Pixels>, cx: &mut TestAppContext) {
        VisualTestContext::from_window(tile, cx).simulate_mouse_up(
            at,
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn only_the_experiment_adds_a_strip(cx: &mut TestAppContext) {
        let app = TestApp::start(&["first", "second"], cx);
        link(&app, 0, 1, cx);
        let tile = app.open_tile(app.notes[0], cx);
        assert_eq!(bounds(tile, "link-strip", cx), None);
        assert_eq!(frame(&app, 1, cx), None);

        switch_on(&app, cx);
        assert!(bounds(tile, "link-strip", cx).is_some());
        // Rolled up, a tile is nothing but its header.
        cx.dispatch_action(tile, ToggleTileShade);
        cx.run_until_parked();
        assert_eq!(bounds(tile, "link-strip", cx), None);
    }

    #[gpui_kit::test]
    fn dropping_the_handle_on_a_tile_links_and_unlinks(cx: &mut TestAppContext) {
        let (app, tiles) = start(&["first", "second"], cx);
        let target = Some(app.notes[1]);
        for is_linked in [false, true] {
            drag(tiles[0], target, cx);
            assert_eq!(
                frame(&app, 1, cx),
                Some(LinkFrame::DropTarget { is_linked })
            );
            assert!(bounds(tiles[1], "link-frame", cx).is_some());

            strip(tiles[0], cx).update(cx, |strip, cx| strip.drop_on(target, cx));
            cx.run_until_parked();
            let expected: &[usize] = if is_linked { &[] } else { &[1] };
            assert_eq!(linked_from(&app, 0), expected);
            assert!(!has_menu(tiles[0], cx));
        }
        assert_eq!(frame(&app, 1, cx), None);
        // The link belongs to the note that the handle was dragged from.
        assert!(linked_from(&app, 1).is_empty());
    }

    #[gpui_kit::test]
    fn a_drag_can_be_given_up(cx: &mut TestAppContext) {
        let (app, tiles) = start(&["first", "second"], cx);
        let target = Some(app.notes[1]);

        drag(tiles[0], target, cx);
        cx.simulate_keystrokes(tiles[0], "escape");
        assert_eq!(frame(&app, 1, cx), None);
        // Nothing starts again while the button is still held.
        VisualTestContext::from_window(tiles[0], cx).simulate_mouse_move(
            OUTSIDE + point(px(9.), px(9.)),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.run_until_parked();
        assert_eq!(frame(&app, 1, cx), None);
        release(tiles[0], OUTSIDE, cx);

        // Let go where no tile is.
        drag(tiles[0], target, cx);
        assert!(frame(&app, 1, cx).is_some());
        release(tiles[0], OUTSIDE, cx);
        assert_eq!(frame(&app, 1, cx), None);

        // The button was released while another program had the pointer.
        drag(tiles[0], target, cx);
        VisualTestContext::from_window(tiles[0], cx).simulate_mouse_move(
            OUTSIDE,
            None,
            Modifiers::none(),
        );
        cx.run_until_parked();
        assert_eq!(frame(&app, 1, cx), None);

        assert!(linked_from(&app, 0).is_empty());
        assert!(!has_menu(tiles[0], cx));
    }

    #[gpui_kit::test]
    fn the_menu_links_without_dragging(cx: &mut TestAppContext) {
        let (app, tiles) = start(&["first", "second", "third"], cx);
        close(tiles[2], cx);
        for expected in [&[1][..], &[]] {
            let handle = handle_position(tiles[0], cx);
            click(tiles[0], handle, cx);
            cx.run_until_parked();
            assert!(has_menu(tiles[0], cx));
            // The only entry: the third note has no tile.
            cx.simulate_keystrokes(tiles[0], "down enter");
            cx.run_until_parked();
            assert_eq!(linked_from(&app, 0), expected);
            assert!(!has_menu(tiles[0], cx));
        }
    }

    #[gpui_kit::test]
    fn a_click_opens_the_menu_and_the_next_one_closes_it(cx: &mut TestAppContext) {
        let (app, tiles) = start(&["note"], cx);
        let handle = handle_position(tiles[0], cx);
        click(tiles[0], handle, cx);
        cx.run_until_parked();
        assert!(has_menu(tiles[0], cx));
        click(tiles[0], handle, cx);
        cx.run_until_parked();
        assert!(!has_menu(tiles[0], cx));

        // A hand that is not quite steady clicks all the same.
        let nearby = handle + point(px(1.), px(2.));
        let mut window = VisualTestContext::from_window(tiles[0], cx);
        window.simulate_mouse_down(handle, MouseButton::Left, Modifiers::none());
        window.simulate_mouse_move(nearby, MouseButton::Left, Modifiers::none());
        release(tiles[0], nearby, cx);
        assert!(has_menu(tiles[0], cx));
        assert!(linked_from(&app, 0).is_empty());
    }

    #[gpui_kit::test]
    fn a_chip_opens_the_other_tile(cx: &mut TestAppContext) {
        let app = TestApp::start(&["first", "second"], cx);
        switch_on(&app, cx);
        link(&app, 0, 1, cx);
        // From the note at the end of the link, which does not store it.
        let tile = app.open_tile(app.notes[1], cx);
        let chip = bounds(tile, "linked-note-0", cx).expect("drawn").center();
        click(tile, chip, cx);
        cx.run_until_parked();
        let is_open = app.state.read_with(cx, |state, _| {
            state.windows.tile_windows.contains_key(&app.notes[0])
        });
        assert!(is_open);
    }

    #[gpui_kit::test]
    fn gathering_opens_the_tiles_of_all_linked_notes(cx: &mut TestAppContext) {
        let app = TestApp::start(&["first", "second", "third", "fourth"], cx);
        switch_on(&app, cx);
        link(&app, 0, 1, cx);
        link(&app, 2, 0, cx);
        let tile = app.open_tile(app.notes[0], cx);
        cx.update_window(tile, |_, window, cx| {
            gather_linked_tiles(app.notes[0], window, cx);
        })
        .expect("the tile is open");
        cx.run_until_parked();
        let is_open = app.state.read_with(cx, |state, _| {
            [0, 1, 2, 3].map(|index| state.windows.tile_windows.contains_key(&app.notes[index]))
        });
        assert_eq!(is_open, [true, true, true, false]);
        let in_front = cx.update(|cx| cx.active_window());
        assert_eq!(in_front, Some(tile), "keeps the focus");
    }

    /// Other platforms ask the window instead; see [`KNOWS_HOVERED_WINDOW`].
    #[cfg(target_os = "macos")]
    #[gpui_kit::test]
    fn the_pointer_on_a_strip_counts_also_in_a_window_behind(cx: &mut TestAppContext) {
        let (app, tiles) = start(&["first", "second"], cx);
        let strip = bounds(tiles[0], "link-strip", cx).expect("drawn").center();
        let shared = cx.update(TileLinks::shared);
        let mut window = VisualTestContext::from_window(tiles[0], cx);
        assert!(!window.update(|window, _| window.is_window_active()));

        window.simulate_mouse_move(strip, None, Modifiers::none());
        let hovered = |cx: &VisualTestContext| shared.read_with(cx, |links, _| links.hovered);
        assert_eq!(hovered(&window), Some(app.notes[0]));

        window.simulate_event(MouseExitEvent {
            position: OUTSIDE,
            pressed_button: None,
            modifiers: Modifiers::none(),
        });
        assert_eq!(hovered(&window), None);
    }

    #[gpui_kit::test]
    fn tiles_linked_with_the_shown_one_have_a_frame(cx: &mut TestAppContext) {
        let (app, tiles) = start(&["first", "second", "third"], cx);
        link(&app, 0, 1, cx);
        let shared = cx.update(TileLinks::shared);
        let framed_with = |index: usize, cx: &mut TestAppContext| {
            shared.update(cx, |links, _| links.active = Some(app.notes[index]));
            [0, 1, 2].map(|index| frame(&app, index, cx).is_some())
        };
        // Both ways, but never around the tile itself or one without a link.
        assert_eq!(framed_with(0, cx), [false, true, false]);
        assert_eq!(framed_with(1, cx), [true, false, false]);
        assert_eq!(framed_with(2, cx), [false, false, false]);

        // The strip that the pointer is on says more than which tile is in front,
        // and a drag says more than both.
        shared.update(cx, |links, cx| {
            links.set_hovered(app.notes[1], true, cx);
            assert_eq!(links.shown(), Some(app.notes[1]));
            let drag = LinkDrag {
                source: app.notes[2],
                target: None,
            };
            links.set_drag(Some(drag), cx);
            assert_eq!(links.shown(), Some(app.notes[2]));
        });

        // Nothing is shown for a tile that has been closed.
        close(tiles[2], cx);
        close(tiles[1], cx);
        let shown = shared.read_with(cx, |links, _| links.shown());
        assert!(shown.is_none_or(|id| id == app.notes[0]), "{shown:?}");
    }

    #[test]
    fn long_titles_are_cut_in_the_menu() {
        let longest = "字".repeat(MENU_TITLE_CHARS);
        assert_eq!(shortened(&longest), longest);
        assert_eq!(shortened(&format!("{longest}字")), format!("{longest}…"));
    }
}
