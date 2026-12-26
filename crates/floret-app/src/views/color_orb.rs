//! The color picker of small windows: one dot that opens into a palette.
//!
//! Tiles and quick notes have no room for a swatch per color, so their header
//! shows the note's color as a dot. Resting the pointer on it opens the
//! palette, for trying colors until the pointer leaves both. A click opens it
//! until a color is picked: for touch and pen, which cannot hover, for the
//! keyboard, whose arrow keys then change the color, and for whoever clicks
//! before it had time to open.
//!
//! The palette must not come between the pointer and what it is heading for.
//! It never covers the dot, where a second click closes it again. It opens
//! under the header or, in a rolled-up tile, which ends with its header, over
//! the title. If that is too short, the palette opens over the buttons on the
//! other side of the dot, and only if the dot is clicked.

use std::time::Duration;

use floret_core::config::MAX_OWN_COLORS;
use floret_core::i18n::TextKey;
use floret_core::model::NoteColor;
use gpui_kit::base::Popup;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ElementExt as _, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Anchor, App, Bounds, ClickEvent, Context, HoverListenerMode, InteractiveElement as _,
    KeyDownEvent, MouseDownEvent, MouseMoveEvent, ParentElement as _, Pixels,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, div, point, px,
};

use crate::text::tr;
use crate::theme::{note_palette_for, ui_rems};
use crate::views::color_palette::{
    Choice, ColorTarget, PRESET_COLUMNS, SWATCH_PADDING, Swatches, own_colors,
};
use crate::views::widgets::color_dot;
use crate::views::{TITLE_BAR_HEIGHT_AT_100, TITLE_BAR_START_PADDING};

/// How long the pointer stays on the dot before the palette opens. Passing
/// over the dot on the way to a button takes less.
const OPEN_DELAY: Duration = Duration::from_millis(150);
/// How long the palette stays without the pointer: enough to cross the gap
/// from the dot, or to come back after overshooting.
const CLOSE_DELAY: Duration = Duration::from_millis(250);

/// Sizes at 100 % UI scale. The dot sits in an extra-small button, as high as
/// the icon buttons beside it, with this much of the header above and below.
const HEADER_MARGIN: f32 = (TITLE_BAR_HEIGHT_AT_100 - 20.) / 2.;
const DOT_DIAMETER: f32 = 12.;
const DOT_IN_PALETTE_DIAMETER: f32 = 14.;
/// Swatches in a header are smaller, so that the palette fits over the title
/// of a rolled-up tile of default width even beside macOS' traffic lights, and
/// both of its rows into the header.
const DOT_IN_HEADER_DIAMETER: f32 = 10.;

/// How wide the palette in a header is: per color a swatch with its padding,
/// and its ring, which does not scale.
fn header_palette_width(rem: Pixels) -> Pixels {
    let columns = PRESET_COLUMNS as f32;
    let swatch = DOT_IN_HEADER_DIAMETER + SWATCH_PADDING;
    ui_rems(columns * swatch).to_pixels(rem) + px(columns * 2.)
}

/// The color that an arrow key goes to from `current`: to the side it goes on
/// around the ends, up and down it stops there.
fn color_beside(current: NoteColor, key: &str, colors: &[NoteColor]) -> Option<NoteColor> {
    // The palette in a header leaves out what the user made.
    let index = colors.iter().position(|color| *color == current);
    let from = index.unwrap_or_default();
    let last = colors.len() - 1;
    let to = match key {
        "right" if from == last => 0,
        "right" => from + 1,
        "left" => from.checked_sub(1).unwrap_or(last),
        "down" => from + PRESET_COLUMNS,
        "up" => from.checked_sub(PRESET_COLUMNS).unwrap_or(from),
        _ => return None,
    };
    Some(colors[if to <= last { to } else { from }])
}

/// Where the palette opens, seen from the dot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PaletteSide {
    /// Under the header.
    Below,
    /// Over the title, for a window that ends with its header.
    OverTitle,
}

impl PaletteSide {
    /// The colors in the palette, row by row.
    fn colors(self, current: NoteColor, cx: &App) -> Vec<NoteColor> {
        let mut colors = NoteColor::PRESETS.to_vec();
        if self == Self::Below {
            let own = own_colors(current, MAX_OWN_COLORS, cx);
            colors.extend(own.into_iter().map(NoteColor::Custom));
        }
        colors
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Palette {
    #[default]
    Closed,
    /// Open while the pointer is on the dot or on the palette.
    Peeking,
    /// Open until a color is picked or it is dismissed.
    Pinned,
}

struct ColorOrb {
    palette: Palette,
    over_dot: bool,
    over_palette: bool,
    /// Whether the pointer was in the window when it last moved on the dot or
    /// the palette, or when the window was last drawn.
    in_window: bool,
    /// The palette was closed from the dot. The pointer is still there, and has
    /// to leave before resting on the dot opens the palette again.
    dismissed: bool,
    /// Opens or closes the palette after a delay; dropping it calls that off.
    pending: Option<Task<()>>,
    /// Where the dot was last drawn, in window coordinates.
    dot: Bounds<Pixels>,
    _subscriptions: [Subscription; 2],
}

impl ColorOrb {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let orb = cx.weak_entity();
        let own_window = window.window_handle();
        let subscriptions = [
            cx.observe_window_activation(window, |this, window, cx| {
                if !window.is_window_active() {
                    this.show(Palette::Closed, cx);
                }
            }),
            // The palette never has the focus, so keys go elsewhere.
            cx.intercept_keystrokes(move |event, window, cx| {
                if window.window_handle() == own_window {
                    let is_escape = event.keystroke.key == "escape";
                    orb.update(cx, |this, cx| this.on_key(is_escape, cx)).ok();
                }
            }),
        ];
        Self {
            palette: Palette::default(),
            over_dot: false,
            over_palette: false,
            in_window: false,
            dismissed: false,
            pending: None,
            dot: Bounds::default(),
            _subscriptions: subscriptions,
        }
    }

    fn show(&mut self, palette: Palette, cx: &mut Context<Self>) {
        self.pending = None;
        if palette == Palette::Closed {
            // The palette's hover listener goes with it and cannot report this.
            self.over_palette = false;
        }
        if self.palette != palette {
            self.palette = palette;
            cx.notify();
        }
    }

    fn show_after(&mut self, delay: Duration, palette: Palette, cx: &mut Context<Self>) {
        self.pending = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            this.update(cx, |this, cx| this.show(palette, cx)).ok();
        }));
    }

    // Only a move puts the pointer on the dot or the palette; `on_hover` just
    // takes it away. GPUI goes by the last position it knows, so when the
    // window is drawn after the pointer has left it from one of them, that one
    // is reported as hovered again.

    /// `may_open` tells whether resting here opens the palette.
    fn on_dot_move(&mut self, may_open: bool, window: &Window, cx: &mut Context<Self>) {
        self.in_window = window.is_window_hovered();
        self.over_dot = true;
        self.on_pointer_changed(cx);
        if may_open && self.palette == Palette::Closed && !self.dismissed && self.pending.is_none()
        {
            self.show_after(OPEN_DELAY, Palette::Peeking, cx);
        }
    }

    fn on_dot_left(&mut self, cx: &mut Context<Self>) {
        self.over_dot = false;
        self.dismissed = false;
        self.on_pointer_changed(cx);
    }

    fn on_palette_move(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.in_window = window.is_window_hovered();
        self.over_palette = true;
        self.on_pointer_changed(cx);
    }

    fn on_palette_left(&mut self, cx: &mut Context<Self>) {
        self.over_palette = false;
        self.on_pointer_changed(cx);
    }

    /// Notices that the pointer has left the window. On Windows nothing reports
    /// it, but the window is drawn then. (On macOS `in_window` is whether the
    /// window is active, and the palette closes with that anyway.)
    fn on_draw(&mut self, in_window: bool, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.in_window, in_window) && !in_window {
            self.over_palette = false;
            self.on_dot_left(cx);
        }
    }

    fn on_pointer_changed(&mut self, cx: &mut Context<Self>) {
        match (self.palette, self.over_dot || self.over_palette) {
            // Left before the palette opened, or came back before it closed.
            (Palette::Closed, false) | (Palette::Peeking, true) => self.pending = None,
            (Palette::Peeking, false) => self.show_after(CLOSE_DELAY, Palette::Closed, cx),
            (Palette::Closed, true) | (Palette::Pinned, _) => {}
        }
    }

    /// The dot was clicked. A palette that hovering just opened is kept, not
    /// closed: the click may have been on its way before the palette showed.
    fn on_dot_click(&mut self, cx: &mut Context<Self>) {
        if self.palette == Palette::Pinned {
            self.dismiss(cx);
        } else {
            self.show(Palette::Pinned, cx);
        }
    }

    /// Escape closes the palette first: a quick note would close with it. Any
    /// other key closes one that only hovering opened, which may cover the text
    /// being typed.
    fn on_key(&mut self, is_escape: bool, cx: &mut Context<Self>) {
        match self.palette {
            Palette::Closed => return,
            Palette::Pinned if !is_escape => return,
            Palette::Peeking | Palette::Pinned => self.dismiss(cx),
        }
        if is_escape {
            cx.stop_propagation();
        }
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        self.dismissed = self.over_dot;
        self.show(Palette::Closed, cx);
    }

    fn on_chosen(&mut self, choice: Choice, cx: &mut Context<Self>) {
        if self.palette == Palette::Pinned || choice == Choice::Custom {
            self.show(Palette::Closed, cx);
        }
    }

    /// Whether the palette fits on `side` without covering the dot.
    fn has_room(&self, side: PaletteSide, rem: Pixels) -> bool {
        match side {
            PaletteSide::Below => true,
            PaletteSide::OverTitle => {
                let title_width = self.dot.left() - px(TITLE_BAR_START_PADDING);
                // The dot is drawn on whole pixels.
                title_width >= header_palette_width(rem) - px(1.)
            }
        }
    }
}

/// The `current` color of `target` as a dot that opens into a palette on `side`;
/// belongs inside [`title_bar_controls`](super::widgets::title_bar_controls).
pub(crate) fn color_orb(
    target: ColorTarget,
    current: NoteColor,
    side: PaletteSide,
    window: &mut Window,
    cx: &mut App,
) -> Popup {
    let orb = window.use_keyed_state("color-orb", cx, ColorOrb::new);
    let in_window = window.is_window_hovered();
    orb.update(cx, |orb, cx| orb.on_draw(in_window, cx));
    let rem = window.rem_size();
    let open = orb.read(cx).palette != Palette::Closed;
    let has_room = orb.read(cx).has_room(side, rem);
    let paper = note_palette_for(current, cx);
    let label = tr(cx, TextKey::ColorLabel);

    let dot = div()
        .id("dot")
        .debug_selector(|| "color-orb".into())
        .on_prepaint({
            let orb = orb.clone();
            move |bounds, _, cx| orb.update(cx, |orb, _| orb.dot = bounds)
        })
        // A key press does not take the pointer off the dot.
        .hover_listener_mode(HoverListenerMode::InputModalityIndependent)
        .on_hover(window.listener_for(&orb, |orb, over: &bool, _, cx| {
            if !over {
                orb.on_dot_left(cx);
            }
        }))
        .on_mouse_move(
            window.listener_for(&orb, move |orb, event: &MouseMoveEvent, window, cx| {
                // With a button held, something is being dragged across.
                let may_open =
                    event.pressed_button.is_none() && orb.has_room(side, window.rem_size());
                orb.on_dot_move(may_open, window, cx);
            }),
        )
        .when(open, |this| {
            let colors = side.colors(current, cx);
            this.on_key_down(move |event: &KeyDownEvent, _, cx| {
                let key = &event.keystroke;
                if key.modifiers.modified() {
                    return;
                }
                if let Some(color) = color_beside(current, &key.key, &colors) {
                    cx.stop_propagation();
                    target.set_color(color, cx);
                }
            })
        })
        .child(
            Button::new("color")
                .ghost()
                .xsmall()
                .selected(open)
                .child(color_dot(current, ui_rems(DOT_DIAMETER), cx))
                .accessibility_label(format!("{label}: {}", tr(cx, TextKey::from(current))))
                .aria_expanded(open)
                .when(!has_room, |this| this.tooltip(label))
                .on_click(
                    window.listener_for(&orb, |orb, _: &ClickEvent, _, cx| orb.on_dot_click(cx)),
                ),
        );

    let popup = Popup::new("color-orb", dot).flex_none();
    let popup = match side {
        PaletteSide::Below => popup
            .anchor(Anchor::TopRight)
            .offset(ui_rems(HEADER_MARGIN).to_pixels(rem)),
        PaletteSide::OverTitle if has_room => {
            let viewport = window.viewport_size();
            popup
                .anchor(Anchor::RightCenter)
                // Off the traffic lights, which macOS draws on top.
                .boundary(Bounds::from_corners(
                    point(px(TITLE_BAR_START_PADDING), px(0.)),
                    point(viewport.width, viewport.height),
                ))
        }
        PaletteSide::OverTitle => popup.anchor(Anchor::LeftCenter),
    };
    if !open {
        return popup;
    }

    let swatches = |diameter: f32| {
        let orb = orb.downgrade();
        Swatches::new(target, current, diameter, move |choice, window, cx| {
            target.choose(choice, window, cx);
            orb.update(cx, |orb, cx| orb.on_chosen(choice, cx)).ok();
        })
    };
    let palette = match side {
        PaletteSide::Below => {
            let swatches = swatches(DOT_IN_PALETTE_DIAMETER);
            v_flex()
                .p(ui_rems(3.))
                .gap(ui_rems(3.))
                .rounded(ui_rems(8.))
                .border_1()
                .border_color(paper.border)
                .shadow_md()
                .child(swatches.presets(cx))
                .child(div().mx(ui_rems(3.)).h(px(1.)).bg(paper.border))
                .child(swatches.own(PRESET_COLUMNS, MAX_OWN_COLORS, cx))
        }
        PaletteSide::OverTitle => {
            // What it covers is as high as the header, and at the far end a
            // sliver of the title or of a button would show.
            let cover = div()
                .absolute()
                .top(ui_rems(-HEADER_MARGIN))
                .bottom(ui_rems(-HEADER_MARGIN))
                .bg(paper.header_bg);
            let cover = if has_room {
                cover.left(ui_rems(-8.)).right_0()
            } else {
                cover.left_0().right(ui_rems(-8.))
            };
            h_flex()
                .w(header_palette_width(rem))
                .child(cover)
                .child(swatches(DOT_IN_HEADER_DIAMETER).presets(cx))
        }
    };
    popup.content(
        palette
            .id("palette")
            .debug_selector(|| "color-palette".into())
            .bg(paper.header_bg)
            .on_hover(window.listener_for(&orb, |orb, over: &bool, _, cx| {
                if !over {
                    orb.on_palette_left(cx);
                }
            }))
            .on_mouse_move(
                window.listener_for(&orb, |orb, _: &MouseMoveEvent, window, cx| {
                    orb.on_palette_move(window, cx);
                }),
            )
            .on_mouse_down_out(
                window.listener_for(&orb, |orb, event: &MouseDownEvent, _, cx| {
                    // A press on the dot is the dot's: it would find the palette
                    // closed and open it again.
                    if !orb.dot.contains(&event.position) {
                        orb.show(Palette::Closed, cx);
                    }
                }),
            ),
    )
}

#[cfg(test)]
mod tests {
    use gpui_kit::{
        AnyWindowHandle, AppContext as _, KeyUpEvent, Keystroke, Modifiers, MouseButton,
        MouseExitEvent, TestAppContext, VisualTestContext, size,
    };

    use super::*;
    use crate::actions::ToggleTileShade;
    use crate::test_app::{TestApp, bounds, click, point_at, resize};

    /// Some spot of a tile away from its header.
    const ELSEWHERE: gpui_kit::Point<Pixels> = point(px(20.), px(200.));

    fn open_tile(app: &TestApp, width: f32, cx: &mut TestAppContext) -> AnyWindowHandle {
        let window = app.open_tile(app.notes[0], cx);
        resize(window, size(px(width), px(240.)), cx);
        window
    }

    fn open_quick_note(app: &TestApp, cx: &mut TestAppContext) -> AnyWindowHandle {
        let note = app.notes[0];
        cx.update(|cx| crate::views::notepad::open_quick_note_window(Some(note), cx));
        cx.run_until_parked();
        quick_notes(app, cx)[0]
    }

    fn quick_notes(app: &TestApp, cx: &mut TestAppContext) -> Vec<AnyWindowHandle> {
        app.state
            .read_with(cx, |state, _| state.windows.quick_note_windows.clone())
    }

    /// The color of the app's first note.
    fn color(app: &TestApp, cx: &mut TestAppContext) -> NoteColor {
        app.state
            .read_with(cx, |state, _| state.note(app.notes[0]).expect("note").color)
    }

    fn pick(window: AnyWindowHandle, swatch: &'static str, cx: &mut TestAppContext) {
        let swatch = bounds(window, swatch, cx).expect("drawn");
        click(window, swatch.center(), cx);
    }

    fn dot(window: AnyWindowHandle, cx: &mut TestAppContext) -> Bounds<Pixels> {
        bounds(window, "color-orb", cx).expect("the dot is always shown")
    }

    fn palette(window: AnyWindowHandle, cx: &mut TestAppContext) -> Option<Bounds<Pixels>> {
        bounds(window, "color-palette", cx)
    }

    #[gpui_kit::test]
    fn resting_on_the_dot_opens_the_palette_and_leaving_closes_it(cx: &mut TestAppContext) {
        let app = TestApp::start(&["note"], cx);
        let window = open_tile(&app, 320., cx);
        let dot = dot(window, cx);

        point_at(window, dot.center(), cx);
        assert_eq!(palette(window, cx), None, "not at once");
        app.wait(OPEN_DELAY, cx);
        let opened = palette(window, cx).expect("open");
        let controls = bounds(window, "title-bar-controls", cx).expect("drawn");
        assert!(!opened.intersects(&controls), "{opened:?} {controls:?}");

        point_at(window, opened.center(), cx);
        app.wait(CLOSE_DELAY, cx);
        assert_eq!(palette(window, cx), Some(opened), "the pointer is on it");

        point_at(window, ELSEWHERE, cx);
        assert!(palette(window, cx).is_some(), "time to come back");
        app.wait(CLOSE_DELAY, cx);
        assert_eq!(palette(window, cx), None);
    }

    /// A fast pointer is last seen on the palette or on the dot before it
    /// leaves the window, which is then drawn once more.
    #[gpui_kit::test]
    fn the_palette_closes_when_the_pointer_leaves_the_window_from_it(cx: &mut TestAppContext) {
        let app = TestApp::start(&["note"], cx);
        let window = open_tile(&app, 320., cx);
        let dot = dot(window, cx);
        for from_palette in [true, false] {
            point_at(window, ELSEWHERE, cx);
            point_at(window, dot.center(), cx);
            app.wait(OPEN_DELAY, cx);
            let opened = palette(window, cx).expect("open");
            let last_seen = if from_palette { opened } else { dot };
            point_at(window, last_seen.center(), cx);

            VisualTestContext::from_window(window, cx).simulate_event(MouseExitEvent {
                position: last_seen.center(),
                ..MouseExitEvent::default()
            });
            cx.update_window(window, |_, window, _| window.refresh())
                .expect("window");
            app.wait(CLOSE_DELAY, cx);
            assert_eq!(palette(window, cx), None, "from palette: {from_palette}");
        }
    }

    /// Windows reports no leaving and only draws the window. The test platform
    /// cannot do that, so this tells the state itself.
    #[gpui_kit::test]
    fn leaving_the_window_unreported_counts_as_leaving_the_dot(cx: &mut TestAppContext) {
        let app = TestApp::start(&["note"], cx);
        let window = open_tile(&app, 320., cx);
        let orb = cx
            .update_window(window, |_, window, cx| {
                cx.new(|cx| ColorOrb::new(window, cx))
            })
            .expect("window");
        for (palette, delay) in [
            (Palette::Peeking, CLOSE_DELAY),
            // Crossed on the way out, just before it would have opened.
            (Palette::Closed, OPEN_DELAY),
        ] {
            cx.update_window(window, |_, window, cx| {
                orb.update(cx, |orb, cx| {
                    orb.show(palette, cx);
                    orb.on_dot_move(true, window, cx);
                    orb.in_window = true;
                    orb.on_draw(false, cx);
                });
            })
            .expect("window");
            app.wait(delay, cx);
            orb.read_with(cx, |orb, _| assert_eq!(orb.palette, Palette::Closed));
        }
    }

    #[gpui_kit::test]
    fn passing_or_dragging_over_the_dot_does_not_open_the_palette(cx: &mut TestAppContext) {
        let app = TestApp::start(&["note"], cx);
        let window = open_tile(&app, 320., cx);
        let dot = dot(window, cx);

        point_at(window, dot.center(), cx);
        app.wait(OPEN_DELAY / 2, cx);
        point_at(window, ELSEWHERE, cx);
        app.wait(OPEN_DELAY, cx);
        assert_eq!(palette(window, cx), None);

        VisualTestContext::from_window(window, cx).simulate_mouse_move(
            dot.center(),
            MouseButton::Left,
            Modifiers::none(),
        );
        app.wait(OPEN_DELAY, cx);
        assert_eq!(palette(window, cx), None);
    }

    #[gpui_kit::test]
    fn a_click_keeps_the_palette_open_until_a_color_is_picked(cx: &mut TestAppContext) {
        let app = TestApp::start(&["note"], cx);
        let window = open_tile(&app, 320., cx);
        let dot = dot(window, cx);

        click(window, dot.center(), cx);
        point_at(window, ELSEWHERE, cx);
        app.wait(CLOSE_DELAY, cx);
        assert!(palette(window, cx).is_some());

        pick(window, "swatch-blue", cx);
        assert_eq!(color(&app, cx), NoteColor::Blue);
        assert_eq!(palette(window, cx), None);
    }

    #[gpui_kit::test]
    fn a_hovered_palette_stays_open_for_trying_colors(cx: &mut TestAppContext) {
        let app = TestApp::start(&["note"], cx);
        let window = open_tile(&app, 320., cx);

        point_at(window, dot(window, cx).center(), cx);
        app.wait(OPEN_DELAY, cx);
        pick(window, "swatch-blue", cx);
        app.wait(CLOSE_DELAY, cx);
        pick(window, "swatch-pink", cx);
        assert_eq!(color(&app, cx), NoteColor::Pink);

        point_at(window, ELSEWHERE, cx);
        app.wait(CLOSE_DELAY, cx);
        assert_eq!(palette(window, cx), None);
    }

    #[gpui_kit::test]
    fn clicking_the_dot_keeps_a_hovered_palette_and_closes_a_pinned_one(cx: &mut TestAppContext) {
        let app = TestApp::start(&["note"], cx);
        let window = open_tile(&app, 320., cx);
        let dot = dot(window, cx);

        point_at(window, dot.center(), cx);
        app.wait(OPEN_DELAY, cx);
        click(window, dot.center(), cx);
        assert!(palette(window, cx).is_some());

        click(window, dot.center(), cx);
        assert_eq!(palette(window, cx), None);
        point_at(window, dot.center() + point(px(1.), px(0.)), cx);
        app.wait(OPEN_DELAY, cx);
        assert_eq!(palette(window, cx), None, "it was just closed from here");

        point_at(window, ELSEWHERE, cx);
        point_at(window, dot.center(), cx);
        app.wait(OPEN_DELAY, cx);
        assert!(palette(window, cx).is_some(), "but coming back opens it");
    }

    #[gpui_kit::test]
    fn a_pinned_palette_closes_on_a_press_elsewhere_and_with_the_window(cx: &mut TestAppContext) {
        let app = TestApp::start(&["note"], cx);
        let window = open_tile(&app, 320., cx);
        let dot = dot(window, cx);

        click(window, dot.center(), cx);
        click(window, ELSEWHERE, cx);
        assert_eq!(palette(window, cx), None);

        click(window, dot.center(), cx);
        assert!(palette(window, cx).is_some());
        VisualTestContext::from_window(window, cx).deactivate_window();
        assert_eq!(palette(window, cx), None);
    }

    #[gpui_kit::test]
    fn escape_closes_the_palette_before_the_quick_note(cx: &mut TestAppContext) {
        let app = TestApp::start(&["note"], cx);
        let window = open_quick_note(&app, cx);
        let dot = dot(window, cx);

        click(window, dot.center(), cx);
        assert!(palette(window, cx).is_some());
        cx.simulate_keystrokes(window, "escape");
        assert_eq!(palette(window, cx), None);
        point_at(window, dot.center() + point(px(1.), px(0.)), cx);
        app.wait(OPEN_DELAY, cx);
        assert_eq!(palette(window, cx), None, "it was just closed from here");

        point_at(window, ELSEWHERE, cx);
        point_at(window, dot.center(), cx);
        app.wait(OPEN_DELAY, cx);
        assert!(palette(window, cx).is_some(), "but coming back opens it");
        cx.simulate_keystrokes(window, "escape");
        assert_eq!(palette(window, cx), None);
        assert_eq!(quick_notes(&app, cx).len(), 1);

        cx.simulate_keystrokes(window, "escape");
        assert!(quick_notes(&app, cx).is_empty());
    }

    #[gpui_kit::test]
    fn typing_closes_a_hovered_palette_and_reaches_the_note(cx: &mut TestAppContext) {
        let app = TestApp::start(&["note"], cx);
        let window = open_quick_note(&app, cx);
        point_at(window, dot(window, cx).center(), cx);
        app.wait(OPEN_DELAY, cx);
        assert!(palette(window, cx).is_some());

        cx.simulate_input(window, "milk");
        assert_eq!(palette(window, cx), None);
        cx.simulate_keystrokes(window, "escape");
        assert!(app.body_on_disk(app.notes[0]).contains("milk"));
    }

    #[gpui_kit::test]
    fn the_keyboard_opens_the_palette_and_changes_the_color(cx: &mut TestAppContext) {
        let app = TestApp::start(&["note"], cx);
        let window = open_tile(&app, 320., cx);
        // Releasing the key clicks the button.
        let press_space = |cx: &mut TestAppContext| {
            let keystroke = Keystroke::parse("space").expect("a key");
            let mut cx = VisualTestContext::from_window(window, cx);
            cx.simulate_event(KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            });
            cx.simulate_event(KeyUpEvent { keystroke });
        };

        cx.simulate_keystrokes(window, "tab");
        press_space(cx);
        assert!(palette(window, cx).is_some(), "the dot is the first stop");

        cx.simulate_keystrokes(window, "right right");
        assert_eq!(color(&app, cx), NoteColor::Blue);
        cx.simulate_keystrokes(window, "down");
        assert_eq!(color(&app, cx), NoteColor::Indigo, "right below it");
        cx.simulate_keystrokes(window, "up left left left");
        assert_eq!(color(&app, cx), NoteColor::White, "around the end");
        assert!(palette(window, cx).is_some());

        press_space(cx);
        assert_eq!(palette(window, cx), None);
        cx.simulate_keystrokes(window, "right");
        assert_eq!(color(&app, cx), NoteColor::White, "closed");
    }

    #[gpui_kit::test]
    fn a_rolled_up_tile_opens_the_palette_over_its_title(cx: &mut TestAppContext) {
        let app = TestApp::start(&["note"], cx);
        // The default width, which on macOS leaves just enough room.
        let window = open_tile(&app, 320., cx);
        cx.dispatch_action(window, ToggleTileShade);
        cx.run_until_parked();
        let height = cx
            .update_window(window, |_, window, _| window.viewport_size().height)
            .expect("window");
        let dot = dot(window, cx);

        point_at(window, dot.center(), cx);
        app.wait(OPEN_DELAY, cx);
        let palette = palette(window, cx).expect("open");
        assert!(palette.right() <= dot.left(), "{palette:?} {dot:?}");
        assert!(palette.left() >= px(TITLE_BAR_START_PADDING), "{palette:?}");
        assert!(palette.top() >= px(0.) && palette.bottom() <= height);
        for swatch in ["swatch-yellow", "swatch-white"] {
            let swatch = bounds(window, swatch, cx).expect("drawn");
            assert!(
                palette.left() <= swatch.left() && swatch.right() <= palette.right(),
                "{swatch:?} in {palette:?}"
            );
            assert!(swatch.top() >= px(0.) && swatch.bottom() <= height);
        }
    }

    #[gpui_kit::test]
    fn without_room_beside_the_dot_only_a_click_opens_the_palette(cx: &mut TestAppContext) {
        let app = TestApp::start(&["note"], cx);
        let window = open_tile(&app, 400., cx);
        cx.dispatch_action(window, ToggleTileShade);
        cx.run_until_parked();
        let narrow = size(px(TITLE_BAR_START_PADDING + 190.), px(36.));
        resize(window, narrow, cx);
        let dot = dot(window, cx);

        point_at(window, dot.center(), cx);
        app.wait(OPEN_DELAY, cx);
        assert_eq!(palette(window, cx), None);

        let before = color(&app, cx);
        click(window, dot.center(), cx);
        let opened = palette(window, cx).expect("open");
        // The dot as it is drawn: on Linux, where the header has fewer buttons,
        // the palette reaches into the empty edge of the button around it.
        let dot_edge = dot.center().x + px(DOT_DIAMETER / 2.);
        assert!(opened.left() >= dot_edge, "{opened:?} {dot:?}");
        assert!(opened.right() <= narrow.width, "{opened:?}");
        click(window, dot.center(), cx);
        assert_eq!(palette(window, cx), None);
        assert_eq!(color(&app, cx), before);
    }
}
