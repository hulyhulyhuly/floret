//! Links between desktop tiles: an experiment, off by default
//! ([`AppConfig::tile_links`](floret_core::config::AppConfig::tile_links)).
//!
//! While it is on, a tile that is not rolled up ends with a strip: a handle, and a
//! chip for every note its own is linked with, which leads to that note's tile. A menu
//! holds the chips there is no room for. Dragging the handle onto another tile links
//! the note to that one; doing it again takes the link back. Clicking the handle offers
//! the tiles in a menu instead. That works without a mouse, and where nothing tells what
//! is under the pointer outside of a window (Linux). The menu also leads to a list of
//! all notes, and gathers the tiles of the linked ones next to this one.
//!
//! A tile that is rolled up has a badge with the number of its links instead, and shows
//! the chips in place of its title when that is clicked.
//!
//! No lines cross the desktop. Instead, a tile gets a frame, and an arrow before its
//! title, while it is linked with the one in front, or with the one on whose strip or
//! title the pointer rests.

use std::time::Duration;

use floret_core::i18n::TextKey;
use floret_core::links::LinkDirection;
use floret_core::model::{Note, NoteId};
use floret_platform::window_ext::{self, WindowCapabilities};
use gpui_kit::base::Popup;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{Icon, Selectable as _, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Anchor, Animation, AnimationExt as _, AnyElement, App, AppContext as _, AsyncWindowContext,
    BoxShadow, ClickEvent, Context, CursorStyle, DismissEvent, Div, Entity, Focusable as _, Global,
    InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent, MouseExitEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point, Render, ScrollHandle,
    Stateful, StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, canvas,
    div, ease_out_quint, px,
};

use crate::actions::{LinkToNote, ToggleTileShade};
use crate::assets::Lucide;
use crate::state::{AppState, FloretAppGlobal, LinkChange};
use crate::text::{AppText, tr, tr_app};
use crate::theme::{NotePalette, note_palette_for, ui_rems};
use crate::views::note_links::{
    LinkPlace, arrow, go_to_note, goes_elsewhere, linked_note_items, linked_rows, shortened,
    toggle_link,
};
use crate::views::tile_placement::{gather_linked_tiles, other_tiles};

/// How far the pointer moves with the button held until it drags the handle.
/// Anything less is a click.
const DRAG_DISTANCE: f64 = 4.;
/// How long the pointer rests on a strip or a title before the linked tiles light up.
/// Crossing the desktop takes less.
const HOVER_DELAY: Duration = Duration::from_millis(120);
/// How long a tile that a link has led to lights up.
const FLASH_DURATION: Duration = Duration::from_millis(400);
const FADE_DURATION: Duration = Duration::from_millis(160);
/// Sizes at 100 % UI scale.
const STRIP_HEIGHT: f32 = 26.;
const CHIP_TITLE_WIDTH: f32 = 120.;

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
    /// The tile on whose strip or title the pointer rests.
    hovered: Option<NoteId>,
    /// The one that will be `hovered` if the pointer stays.
    reached: Option<(NoteId, Task<()>)>,
    /// The tile that a link has led to just now.
    flash: Option<(NoteId, Task<()>)>,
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

    /// The pointer is on the strip or the title of `id`.
    fn pointer_on(&mut self, id: NoteId, cx: &mut Context<Self>) {
        let is_known = self.hovered == Some(id)
            || self
                .reached
                .as_ref()
                .is_some_and(|(reached, _)| *reached == id);
        if is_known {
            return;
        }
        let rests = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(HOVER_DELAY).await;
            this.update(cx, |this, cx| {
                this.reached = None;
                this.hovered = Some(id);
                cx.notify();
            })
            .ok();
        });
        self.reached = Some((id, rests));
    }

    /// The pointer is no longer on the strip or the title of `id`.
    fn pointer_left(&mut self, id: NoteId, cx: &mut Context<Self>) {
        self.reached.take_if(|(reached, _)| *reached == id);
        if set_or_clear(&mut self.hovered, id, false) {
            cx.notify();
        }
    }

    /// Lights up the tile of `id` for a moment, so that the user finds it.
    pub(crate) fn flash(&mut self, id: NoteId, cx: &mut Context<Self>) {
        let ends = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FLASH_DURATION).await;
            this.update(cx, |this, cx| {
                this.flash = None;
                cx.notify();
            })
            .ok();
        });
        self.flash = Some((id, ends));
        cx.notify();
    }

    /// The tile of `id` closed.
    fn forget(&mut self, id: NoteId, cx: &mut Context<Self>) {
        self.set_active(id, false, cx);
        self.pointer_left(id, cx);
        if self.drag.is_some_and(|drag| drag.source == id) {
            self.set_drag(None, cx);
        }
    }
}

/// Lets `area`, a part of the tile of `id`, show the links of that tile while the
/// pointer rests on it. The tile needs [`hover_listeners`] as well.
pub(crate) fn shows_links(area: Stateful<Div>, id: NoteId, cx: &mut App) -> Stateful<Div> {
    let links = TileLinks::shared(cx);
    let left = links.clone();
    area.on_mouse_move(move |_: &MouseMoveEvent, window, cx| {
        if !KNOWS_HOVERED_WINDOW || window.is_window_hovered() {
            links.update(cx, |links, cx| links.pointer_on(id, cx));
        }
    })
    .on_hover(move |is_hovered: &bool, _, cx| {
        if !is_hovered {
            left.update(cx, |links, cx| links.pointer_left(id, cx));
        }
    })
}

/// Notices that the pointer has left an area of [`shows_links`] and the window of the
/// tile of `id` at once, which the area is not told. To be drawn with the tile.
pub(crate) fn hover_listeners(id: NoteId, window: &Window, cx: &mut App) -> impl IntoElement {
    let links = TileLinks::shared(cx);
    if KNOWS_HOVERED_WINDOW && !window.is_window_hovered() {
        links.update(cx, |links, cx| links.pointer_left(id, cx));
    }
    canvas(
        |_, _, _| {},
        move |_, _, window, _| {
            window.on_mouse_event(move |_: &MouseExitEvent, phase, _, cx| {
                if phase.capture() {
                    links.update(cx, |links, cx| links.pointer_left(id, cx));
                }
            });
        },
    )
    .absolute()
    .size_0()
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
    /// Knows how wide the chips are.
    chips: ScrollHandle,
    /// How many of them had no room when they were drawn last.
    hidden_chips: usize,
    /// The chips stand in place of the title of the tile, which is rolled up.
    is_over_title: bool,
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
                if !is_active {
                    this.show_over_title(false, cx);
                }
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
            chips: ScrollHandle::new(),
            hidden_chips: 0,
            is_over_title: false,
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
            toggle_link(self.note_id, target, false, cx);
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
    fn render_chips(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let shown = self.links.read(cx).shown();
        let rows = linked_rows(self.note_id, self.app.read(cx));
        // A part of the only chip says more than the menu for those without room.
        let may_shrink = rows.len() == 1;
        rows.into_iter()
            .enumerate()
            .map(|(index, row)| {
                let id = row.id;
                Button::new(("linked-note", index))
                    .debug_selector(move || format!("linked-note-{index}"))
                    .ghost()
                    .xsmall()
                    .map(|this| {
                        if may_shrink {
                            this.flex_shrink(1.).min_w_0()
                        } else {
                            this.flex_none()
                        }
                    })
                    .selected(shown == Some(id))
                    .accessibility_label(row.hint.clone())
                    .tooltip(row.hint)
                    .child(
                        h_flex()
                            .min_w_0()
                            .gap_1()
                            .child(Icon::new(arrow(row.direction)).xsmall().flex_none())
                            .child(
                                div()
                                    .min_w_0()
                                    .max_w(ui_rems(CHIP_TITLE_WIDTH))
                                    .truncate()
                                    .child(row.title),
                            ),
                    )
                    .on_click(cx.listener(move |this, event, window, cx| {
                        this.show_over_title(false, cx);
                        go_to_note(id, LinkPlace::Tile, goes_elsewhere(event, cx), window, cx);
                    }))
                    .into_any_element()
            })
            .collect()
    }

    /// The chips in a row as wide as there is room, and a menu for those that do not fit.
    fn render_chip_row(&self, chips: Vec<AnyElement>, cx: &mut Context<Self>) -> Div {
        let (note_id, hidden) = (self.note_id, self.hidden_chips);
        let this = cx.weak_entity();
        // Drawn after the chips, so it finds out how wide they are now.
        let measure = canvas(
            move |_, _, cx| {
                this.update(cx, Self::count_hidden_chips).ok();
            },
            |_, _, _, _| {},
        );
        h_flex()
            .flex_1()
            .min_w_0()
            .gap_0p5()
            .child(
                h_flex()
                    .id("linked-notes")
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .overflow_x_scroll()
                    .track_scroll(&self.chips)
                    .children(chips),
            )
            .child(measure.absolute().size_0())
            .when(hidden > 0, |this| {
                let more = Button::new("more-links")
                    .label(format!("+{hidden}"))
                    .ghost()
                    .xsmall();
                let more = if self.is_over_title {
                    // A rolled-up tile is too low for a menu, but not its strip.
                    more.tooltip(tr_app(cx, AppText::ExpandTile))
                        .on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(ToggleTileShade), cx);
                        })
                        .into_any_element()
                } else {
                    more.tooltip(tr_app(cx, AppText::LinkedNotes))
                        .dropdown_menu_with_anchor(Anchor::BottomRight, move |menu, window, cx| {
                            let menu = fitted_menu(menu, window);
                            linked_note_items(menu, note_id, LinkPlace::Tile, cx)
                        })
                        .into_any_element()
                };
                this.child(
                    div()
                        .debug_selector(|| "more-links".into())
                        .flex_none()
                        .child(more),
                )
            })
    }

    fn count_hidden_chips(&mut self, cx: &mut Context<Self>) {
        let right = self.chips.bounds().right() + px(1.);
        let hidden = (0..self.chips.children_count())
            .filter_map(|index| self.chips.bounds_for_item(index))
            .filter(|chip| chip.right() > right)
            .count();
        if self.hidden_chips != hidden {
            self.hidden_chips = hidden;
            // The window is being drawn, which nothing can ask for meanwhile.
            let this = cx.weak_entity();
            cx.defer(move |cx| {
                this.update(cx, |_, cx| cx.notify()).ok();
            });
        }
    }

    // ----- In the header of a rolled-up tile -------------------------------

    /// How many links there are, for a tile without a strip. A click shows the chips in
    /// place of its title.
    pub(crate) fn render_badge(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let count = self.app.read(cx).linked_with(self.note_id).len();
        if count == 0 {
            return None;
        }
        let badge = Button::new("link-badge")
            .ghost()
            .xsmall()
            .icon(Icon::new(Lucide::Link))
            .label(count.to_string())
            .selected(self.is_over_title)
            .tooltip(tr_app(cx, AppText::LinkedNotes))
            .on_click(cx.listener(|this, _, _, cx| {
                this.show_over_title(!this.is_over_title, cx);
            }));
        let badge = div()
            .debug_selector(|| "link-badge".into())
            .flex_none()
            .child(badge);
        Some(badge.into_any_element())
    }

    /// The chips, if they are to be shown in place of the title.
    pub(crate) fn render_over_title(&self, cx: &mut Context<Self>) -> Option<Div> {
        self.is_over_title.then(|| {
            let chips = self.render_chips(cx);
            self.render_chip_row(chips, cx)
        })
    }

    pub(crate) fn show_over_title(&mut self, is_over_title: bool, cx: &mut Context<Self>) {
        if self.is_over_title != is_over_title {
            self.is_over_title = is_over_title;
            cx.notify();
        }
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
        let Some(note) = self.app.read(cx).note(note_id) else {
            return div().into_any_element();
        };
        let palette = note_palette_for(note.color, cx);
        let chips = self.render_chips(cx);
        let shows_hint = chips.is_empty() && self.can_drag && window.is_window_hovered();

        shows_links(h_flex().id("link-strip"), note_id, cx)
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
            .child(self.render_handle(cx))
            .map(|this| {
                if shows_hint {
                    this.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .opacity(0.7)
                            .child(tr_app(cx, AppText::LinkStripHint)),
                    )
                } else {
                    this.child(self.render_chip_row(chips, cx))
                }
            })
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
            Some((from, window.scale_factor(), other_tiles(source, cx)))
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

/// Lets `menu` scroll if the window, which it cannot leave, is too small for it.
fn fitted_menu(menu: PopupMenu, window: &Window) -> PopupMenu {
    menu.scrollable(true)
        // Menus keep 8 px off the window's edges and have a border.
        .max_h(window.viewport_size().height - px(18.))
}

/// The notes that `source` links to, checked, and then the other tiles on the
/// desktop. Choosing one changes that.
fn link_items(menu: PopupMenu, source: NoteId, window: &Window, cx: &App) -> PopupMenu {
    let state = FloretAppGlobal::state(cx);
    let state = state.read(cx);
    let linked = state
        .linked_with(source)
        .iter()
        .filter(|linked| linked.direction != LinkDirection::Incoming)
        .filter_map(|linked| state.note(linked.id))
        .map(|note| (note, true));
    let others = state
        .notes()
        .iter()
        .filter(|other| other.id != source && !state.links_to(source, other.id))
        .filter(|other| state.windows.tile_windows.contains_key(&other.id))
        .map(|note| (note, false));

    let untitled = tr(cx, TextKey::Untitled);
    let empty = fitted_menu(menu, window);
    let can_gather =
        WindowCapabilities::current().placement && !state.linked_with(source).is_empty();
    let menu = linked.chain(others).fold(empty, |menu, (note, is_linked)| {
        let target = note.id;
        menu.item(
            PopupMenuItem::new(shortened(&note.display_title(untitled)))
                .checked(is_linked)
                .on_click(move |_, _, cx| toggle_link(source, target, false, cx)),
        )
    });
    let menu = if menu.is_empty() {
        menu
    } else {
        menu.separator()
    };
    menu.item(
        PopupMenuItem::new(tr_app(cx, AppText::LinkToNote)).on_click(|_, window, cx| {
            // Once the menu is closed and has given the focus back.
            window.defer(cx, |window, cx| {
                window.dispatch_action(Box::new(LinkToNote), cx);
            });
        }),
    )
    .when(can_gather, |menu| {
        menu.item(
            PopupMenuItem::new(tr_app(cx, AppText::GatherTiles))
                .on_click(move |_, window, cx| gather_linked_tiles(source, window, cx)),
        )
    })
}

/// Why a tile has a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LinkFrame {
    /// It is linked with the tile whose links are shown. Which way, is seen from here.
    Linked(LinkDirection),
    /// The handle of another tile is over it. This is what dropping it would do.
    DropTarget(LinkChange),
    /// A link has led here just now.
    Flash,
}

impl LinkFrame {
    fn of(note: &Note, links: &TileLinks, state: &AppState) -> Option<Self> {
        if links.flash.as_ref().is_some_and(|(id, _)| *id == note.id) {
            return Some(Self::Flash);
        }
        let config = state.config();
        if !config.tile_links {
            return None;
        }
        let other = state.note(links.shown()?)?;
        if links.drag.is_some_and(|drag| drag.target == Some(note.id)) {
            let change = state.next_link_change(other.id, note.id);
            return Some(Self::DropTarget(change));
        }
        if !config.tile_link_resonance {
            return None;
        }
        let linked = state.linked_with(note.id).iter();
        linked
            .filter(|linked| linked.id == other.id)
            .map(|linked| Self::Linked(linked.direction))
            .next()
    }

    fn current(note: &Note, cx: &App) -> Option<Self> {
        let links = cx.try_global::<TileLinksGlobal>()?.0.read(cx);
        Self::of(note, links, FloretAppGlobal::state(cx).read(cx))
    }
}

/// Which way the tile of `note` is linked with the one whose links are shown, if it has
/// a frame for that. Says what the frame does not, and to those who do not see its color.
pub(crate) fn link_arrow(note: &Note, cx: &App) -> Option<Lucide> {
    match LinkFrame::current(note, cx)? {
        LinkFrame::Linked(direction) => Some(arrow(direction)),
        LinkFrame::DropTarget(_) | LinkFrame::Flash => None,
    }
}

/// Drawn over the tile of `note` while its links have something to tell. Lets
/// the pointer through.
pub(crate) fn link_frame(note: &Note, palette: &NotePalette, cx: &App) -> Option<AnyElement> {
    let frame = LinkFrame::current(note, cx)?;
    let glow = BoxShadow::new(px(0.), px(0.), palette.accent.opacity(0.5))
        .blur_radius(px(12.))
        .inset();
    let around = div()
        .absolute()
        .inset_0()
        .border_2()
        .border_color(palette.accent)
        .shadow(vec![glow])
        .debug_selector(|| "link-frame".into());
    // Those who asked the system for less motion see the last state at once.
    let change = match frame {
        LinkFrame::Linked(_) => {
            let fade = Animation::new(FADE_DURATION).with_easing(ease_out_quint());
            let fading = around.with_animation("link-frame", fade, Div::opacity);
            return Some(fading.into_any_element());
        }
        LinkFrame::Flash => return Some(around.into_any_element()),
        LinkFrame::DropTarget(change) => change,
    };
    let label = match change {
        LinkChange::Made => AppText::LinkTiles,
        LinkChange::Removed => AppText::RemoveLink,
        LinkChange::InText => AppText::LinkedInText,
    };
    let around = around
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
        );
    Some(around.into_any_element())
}

#[cfg(test)]
mod tests {
    use floret_core::config::AppConfig;
    use floret_core::storage::NoteStore as _;
    use gpui_kit::{AnyWindowHandle, Modifiers, TestAppContext, VisualTestContext, point, size};

    use super::*;
    use crate::test_app::{TestApp, act_and_type, bounds, click, close, resize, view};
    use crate::views::TITLE_BAR_START_PADDING;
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
        for (change, expected) in [(LinkChange::Made, &[1][..]), (LinkChange::Removed, &[])] {
            drag(tiles[0], target, cx);
            assert_eq!(frame(&app, 1, cx), Some(LinkFrame::DropTarget(change)));
            assert!(bounds(tiles[1], "link-frame", cx).is_some());

            strip(tiles[0], cx).update(cx, |strip, cx| strip.drop_on(target, cx));
            cx.run_until_parked();
            assert_eq!(linked_from(&app, 0), expected);
            assert!(!has_menu(tiles[0], cx));
        }
        assert_eq!(frame(&app, 1, cx), None);
        // The link belongs to the note that the handle was dragged from.
        assert!(linked_from(&app, 1).is_empty());
    }

    #[gpui_kit::test]
    fn a_link_in_the_text_is_left_to_the_text(cx: &mut TestAppContext) {
        let (app, tiles) = start(&["first\n\nsee [[second]]", "second"], cx);
        assert!(bounds(tiles[0], "linked-note-0", cx).is_some());
        assert!(bounds(tiles[1], "linked-note-0", cx).is_some());

        let target = Some(app.notes[1]);
        drag(tiles[0], target, cx);
        let nothing = LinkFrame::DropTarget(LinkChange::InText);
        assert_eq!(frame(&app, 1, cx), Some(nothing));
        strip(tiles[0], cx).update(cx, |strip, cx| strip.drop_on(target, cx));
        cx.run_until_parked();
        assert!(linked_from(&app, 0).is_empty());

        // Stored as well, by another program: without that, it is still in the text.
        app.other_process()
            .update_note::<floret_core::CoreError>(app.notes[0], |note| {
                note.link_to(app.notes[1], None)
            })
            .expect("link elsewhere");
        app.reload(cx);
        assert_eq!(linked_from(&app, 0), [1]);
        let change = app.state.update(cx, |state, cx| {
            state.toggle_note_link(app.notes[0], app.notes[1], cx)
        });
        assert_eq!(change, Some(LinkChange::InText));
        assert!(linked_from(&app, 0).is_empty());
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
        app.wait(HOVER_DELAY, &mut window);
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

        // Where the pointer rests says more than which tile is in front, and a drag says
        // more than both.
        shared.update(cx, |links, cx| {
            links.hovered = Some(app.notes[1]);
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

    #[gpui_kit::test]
    fn crossing_a_tile_shows_no_links_but_resting_on_it_does(cx: &mut TestAppContext) {
        let app = TestApp::start(&["first", "second"], cx);
        let shared = cx.update(TileLinks::shared);
        let [first, second] = app.notes[..] else {
            panic!("two notes");
        };
        let hovered = |cx: &TestAppContext| shared.read_with(cx, |links, _| links.hovered);

        shared.update(cx, |links, cx| links.pointer_on(first, cx));
        app.wait(HOVER_DELAY / 2, cx);
        assert_eq!(hovered(cx), None);
        shared.update(cx, |links, cx| links.pointer_left(first, cx));
        app.wait(HOVER_DELAY, cx);
        assert_eq!(hovered(cx), None);

        shared.update(cx, |links, cx| links.pointer_on(first, cx));
        app.wait(HOVER_DELAY, cx);
        assert_eq!(hovered(cx), Some(first));
        // Moving on within the tile starts nothing over. Reaching the next one does.
        shared.update(cx, |links, cx| {
            links.pointer_on(first, cx);
            assert!(links.reached.is_none());
            links.pointer_left(first, cx);
            links.pointer_on(second, cx);
        });
        assert_eq!(hovered(cx), None);
        app.wait(HOVER_DELAY, cx);
        assert_eq!(hovered(cx), Some(second));
    }

    #[gpui_kit::test]
    fn linked_tiles_light_up_only_if_the_user_wants_that(cx: &mut TestAppContext) {
        let (app, tiles) = start(&["first", "second"], cx);
        link(&app, 0, 1, cx);
        cx.update(TileLinks::shared)
            .update(cx, |links, cx| links.set_active(app.notes[0], true, cx));
        let arrow = |cx: &mut TestAppContext| {
            cx.update(|cx| {
                let note = app.state.read(cx).note(app.notes[1]).expect("the note");
                link_arrow(note, cx)
            })
        };
        // Seen from the tile with the frame.
        let incoming = LinkFrame::Linked(LinkDirection::Incoming);
        assert_eq!(frame(&app, 1, cx), Some(incoming));
        assert_eq!(arrow(cx), Some(Lucide::MoveLeft));

        app.state.update(cx, |state, cx| {
            let config = AppConfig {
                tile_link_resonance: false,
                ..state.config().clone()
            };
            assert!(state.save_config(&config, cx));
        });
        cx.run_until_parked();
        assert_eq!(frame(&app, 1, cx), None);
        assert_eq!(arrow(cx), None);
        // What a drag does is still to be seen, and so is where a link has led.
        drag(tiles[0], Some(app.notes[1]), cx);
        let removes = LinkFrame::DropTarget(LinkChange::Removed);
        assert_eq!(frame(&app, 1, cx), Some(removes));
        release(tiles[0], OUTSIDE, cx);
        cx.update(TileLinks::shared)
            .update(cx, |links, cx| links.flash(app.notes[1], cx));
        assert_eq!(frame(&app, 1, cx), Some(LinkFrame::Flash));
        app.wait(FLASH_DURATION, cx);
        assert_eq!(frame(&app, 1, cx), None);
    }

    #[gpui_kit::test]
    fn chips_without_room_are_in_a_menu(cx: &mut TestAppContext) {
        let app = TestApp::start(
            &["source", "first target", "second one", "third of them"],
            cx,
        );
        switch_on(&app, cx);
        for target in 1..4 {
            link(&app, 0, target, cx);
        }
        let tile = app.open_tile(app.notes[0], cx);
        let hidden = |cx: &mut TestAppContext| {
            cx.run_until_parked();
            strip(tile, cx).read_with(cx, |strip, _| strip.hidden_chips)
        };
        resize(tile, size(px(600.), px(200.)), cx);
        assert_eq!(hidden(cx), 0);
        assert_eq!(bounds(tile, "more-links", cx), None);

        resize(tile, size(px(200.), px(200.)), cx);
        let count = hidden(cx);
        assert!((1..3).contains(&count), "{count} of 3");
        let more = bounds(tile, "more-links", cx).expect("drawn");
        assert!(more.right() <= px(200.), "{more:?}");
        click(tile, more.center(), cx);
        cx.run_until_parked();
        // Below its heading, the menu starts with the first of all linked notes.
        cx.simulate_keystrokes(tile, "down enter");
        cx.run_until_parked();
        let open = app.state.read_with(cx, |state, _| {
            [1, 2, 3].map(|index| state.windows.tile_windows.contains_key(&app.notes[index]))
        });
        assert_eq!(open, [true, false, false]);
    }

    #[gpui_kit::test]
    fn a_rolled_up_tile_shows_its_links_over_its_title(cx: &mut TestAppContext) {
        let (app, tiles) = start(&["first", "second", "third"], cx);
        link(&app, 0, 1, cx);
        close(tiles[1], cx);
        for tile in [tiles[0], tiles[2]] {
            resize(tile, size(px(320.), px(200.)), cx);
            assert_eq!(bounds(tile, "link-badge", cx), None);
            cx.dispatch_action(tile, ToggleTileShade);
            cx.run_until_parked();
        }
        assert_eq!(bounds(tiles[2], "link-badge", cx), None, "without links");
        assert!(bounds(tiles[0], "tile-title", cx).is_some());

        let badge = bounds(tiles[0], "link-badge", cx).expect("drawn");
        let controls = bounds(tiles[0], "title-bar-controls", cx).expect("drawn");
        assert!(badge.right() <= controls.left());
        click(tiles[0], badge.center(), cx);
        cx.run_until_parked();
        assert_eq!(bounds(tiles[0], "tile-title", cx), None);
        let chip = bounds(tiles[0], "linked-note-0", cx).expect("drawn");
        assert!(chip.right() <= badge.left());

        // It leads to the other tile, and the title is back.
        click(tiles[0], chip.center(), cx);
        cx.run_until_parked();
        assert!(bounds(tiles[0], "tile-title", cx).is_some());
        let is_open = app.state.read_with(cx, |state, _| {
            state.windows.tile_windows.contains_key(&app.notes[1])
        });
        assert!(is_open);
    }

    #[gpui_kit::test]
    fn a_rolled_up_tile_unrolls_for_links_without_room(cx: &mut TestAppContext) {
        let (app, tiles) = start(&["source", "first target", "second one"], cx);
        link(&app, 0, 1, cx);
        link(&app, 0, 2, cx);
        let is_rolled_up = |cx: &mut TestAppContext| {
            app.state
                .read_with(cx, |state, _| state.note(app.notes[0]).unwrap().shaded)
        };
        let width = px(TITLE_BAR_START_PADDING + 288.);
        resize(tiles[0], size(width, px(200.)), cx);
        cx.dispatch_action(tiles[0], ToggleTileShade);
        cx.run_until_parked();
        assert!(is_rolled_up(cx));

        let badge = bounds(tiles[0], "link-badge", cx).expect("drawn");
        click(tiles[0], badge.center(), cx);
        cx.run_until_parked();
        let more = bounds(tiles[0], "more-links", cx).expect("drawn");
        assert!(more.right() <= badge.left());
        click(tiles[0], more.center(), cx);
        cx.run_until_parked();
        assert!(!is_rolled_up(cx));
        assert!(bounds(tiles[0], "tile-title", cx).is_some());
    }

    #[gpui_kit::test]
    fn any_note_can_be_chosen_from_a_list(cx: &mut TestAppContext) {
        let app = TestApp::start(&["source", "alpha", "beta"], cx);
        let tile = app.open_tile(app.notes[0], cx);
        for expected in [&[1][..], &[]] {
            act_and_type(tile, LinkToNote, "alp", cx);
            // Its keys are not those of the tile.
            cx.simulate_keystrokes(tile, "enter");
            cx.run_until_parked();
            assert_eq!(linked_from(&app, 0), expected);
            let is_editing = view::<TileView>(tile, cx).read_with(cx, |tile, _| tile.is_editing());
            assert!(!is_editing);
        }

        // Escape closes the list and nothing else.
        act_and_type(tile, crate::actions::EditInPlace, "more ", cx);
        act_and_type(tile, LinkToNote, "alp", cx);
        cx.simulate_keystrokes(tile, "escape");
        cx.run_until_parked();
        cx.simulate_input(tile, "text ");
        cx.run_until_parked();
        assert!(view::<TileView>(tile, cx).read_with(cx, |tile, _| tile.is_editing()));
        cx.simulate_keystrokes(tile, "escape");
        cx.run_until_parked();
        assert!(app.body_on_disk(app.notes[0]).contains("more text "));
        assert!(linked_from(&app, 0).is_empty());
    }
}
