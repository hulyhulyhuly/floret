//! Windows and the panes they are built from.
//!
//! Every window kind exposes one `open_*` function. They are idempotent: a
//! window that is already open is focused instead of duplicated (see
//! [`open_in_slot`]).

pub mod about;
pub(crate) mod color_editor;
pub(crate) mod color_orb;
pub(crate) mod color_palette;
pub mod command_palette;
pub mod editor;
pub(crate) mod font_picker;
pub mod history;
pub mod integrations;
pub mod main_window;
pub mod note_actions;
pub(crate) mod note_links;
pub(crate) mod note_text;
pub mod notepad;
pub mod preview;
pub mod settings;
pub mod shortcuts;
pub mod tile;
pub(crate) mod tile_links;
pub(crate) mod tile_placement;
pub(crate) mod updates;
pub(crate) mod widgets;

use gpui_kit::base::Root;
use gpui_kit::component::{ActiveTheme as _, TitleBar};
use gpui_kit::{
    AnyWindowHandle, App, Bounds, Context, Entity, Pixels, Point, Render, Size, Window,
    WindowBounds, WindowOptions, point, px, size,
};

use crate::state::{FloretAppGlobal, WindowSlot};
use crate::theme::{current_ui_scale, scaled_px};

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
    if options.app_id.is_none() {
        options.app_id = Some(floret_platform::DESKTOP_ID.to_owned());
    }
    if options.icon.is_none() {
        options.icon = crate::assets::brand_window_icon(cx.theme().is_dark());
    }
    let wanted = options.window_bounds.map(|bounds| bounds.get_bounds().size);
    let task = gpui_kit::open_window(options, cx, move |window, cx| {
        if let Some(wanted) = wanted {
            insist_on_size(wanted, window);
        }
        build(window, cx)
    });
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

/// Gives a new window the size it was meant to have, if it has another one.
///
/// Windows creates it on the primary display. If the one it opens on has another scale,
/// the system scales it on the way there, as when the user drags it over.
fn insist_on_size(wanted: Size<Pixels>, window: &mut Window) {
    let difference = window.viewport_size() - wanted;
    if difference.width.abs() > px(1.) || difference.height.abs() > px(1.) {
        window.resize(wanted);
    }
}

/// Brings a window to the front (and the app with it).
pub(crate) fn focus_window(handle: AnyWindowHandle, cx: &mut App) {
    cx.activate(true);
    handle
        .update(cx, |_, window, _| window.activate_window())
        .ok();
}

/// Runs `update` on what `window` shows, if that is a `V`.
pub(crate) fn update_view_in<V: Render + 'static>(
    window: AnyWindowHandle,
    cx: &mut App,
    update: impl FnOnce(&mut V, &mut Window, &mut Context<V>),
) {
    window
        .update(cx, |root, window, cx| {
            let view = root
                .downcast::<Root>()
                .ok()
                .and_then(|root| root.read(cx).view().clone().downcast::<V>().ok());
            if let Some(view) = view {
                view.update(cx, |view, cx| update(view, window, cx));
            }
        })
        .ok();
}

/// Options for a window with Floret's custom title bar, centered on the
/// primary display.
///
/// `width`, `height` and `min` are the sizes at 100 % UI scale: they grow
/// with the UI scale, but never past the display's usable area.
pub(crate) fn centered_window_options(
    width: f32,
    height: f32,
    min: Size<f32>,
    cx: &App,
) -> WindowOptions {
    let scale = current_ui_scale(cx);
    let available = cx
        .primary_display()
        .map(|display| display.visible_bounds().size);
    let (window_size, min_size) = fit_window(size(width, height), min, scale, available);
    let bounds = Bounds::centered(None, window_size, cx);
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(min_size),
        ..title_bar_window_options(scale)
    }
}

/// [`centered_window_options`] for a window of a fixed size that belongs to
/// `opener`: it opens beside that one, on the same display.
pub(crate) fn window_options_beside(
    opener: &Window,
    desired: Size<f32>,
    cx: &App,
) -> WindowOptions {
    let mut options = centered_window_options(desired.width, desired.height, desired, cx);
    if let Some(display) = opener.display(cx) {
        let bounds = beside(
            opener.window_bounds().get_bounds(),
            rescaled_window_size(desired, current_ui_scale(cx), opener, cx),
            display.visible_bounds(),
            &[],
        );
        options.window_bounds = Some(WindowBounds::Windowed(bounds));
        options.window_min_size = Some(bounds.size);
        options.display_id = Some(display.id());
    }
    options
}

/// Where something of `size` stands next to `anchor`: on its right, on its left, below it
/// or above it, whichever comes first that has room on the `screen` and is free of
/// `others`. If none of them is free, it covers some of `others`, and if there is no room
/// next to `anchor` at all, the middle of that. All of it is on the `screen`.
fn beside(
    anchor: Bounds<Pixels>,
    size: Size<Pixels>,
    screen: Bounds<Pixels>,
    others: &[Bounds<Pixels>],
) -> Bounds<Pixels> {
    let gap = px(8.);
    let last = screen.bottom_right() - point(size.width, size.height);
    let on_screen =
        |origin: Point<Pixels>| Bounds::new(origin.min(&last).max(&screen.origin), size);
    let with_room = [
        point(anchor.right() + gap, anchor.top()),
        point(anchor.left() - gap - size.width, anchor.top()),
        point(anchor.left(), anchor.bottom() + gap),
        point(anchor.left(), anchor.top() - gap - size.height),
    ]
    .into_iter()
    .map(on_screen)
    .filter(|place| !place.intersects(&anchor));
    let is_free = |place: &Bounds<Pixels>| others.iter().all(|other| !place.intersects(other));
    let free = with_room.clone().find(is_free);
    free.or_else(|| with_room.clone().next())
        .unwrap_or_else(|| on_screen(Bounds::centered_at(anchor.center(), size).origin))
}

/// The size of a window designed as `desired` at 100 % UI scale, at
/// `scale` and kept on the display `window` is on: for fixed-size windows,
/// which must follow a live zoom themselves.
pub(crate) fn rescaled_window_size(
    desired: Size<f32>,
    scale: f32,
    window: &Window,
    cx: &App,
) -> Size<Pixels> {
    let available = window
        .display(cx)
        .map(|display| display.visible_bounds().size);
    fit_window(desired, size(0., 0.), scale, available).0
}

/// [`TitleBar::window_options`] for a title bar drawn at `scale`.
///
/// The bar grows with the UI scale (see `widgets::title_bar`), so the macOS
/// traffic lights, which keep their native size, are moved down to stay
/// centered in it. Other platforms ignore the position.
pub(crate) fn title_bar_window_options(scale: f32) -> WindowOptions {
    let mut options = TitleBar::window_options();
    if let Some(titlebar) = options.titlebar.as_mut() {
        titlebar.traffic_light_position = Some(traffic_light_position(scale));
    }
    options
}

/// The title bar height at 100 % UI scale (gpui-component's
/// `TITLE_BAR_HEIGHT`).
pub(crate) const TITLE_BAR_HEIGHT_AT_100: f32 = 34.;

/// gpui-component's title bar start padding, which does not scale: on macOS
/// it is the room the native traffic lights take.
pub(crate) const TITLE_BAR_START_PADDING: f32 = if cfg!(target_os = "macos") { 80. } else { 12. };

/// gpui-component's traffic light inset at 100 % (9, 9), which centers the
/// 16 px tall native buttons in the 34 px bar.
const TRAFFIC_LIGHT_INSET: f32 = 9.;
const TRAFFIC_LIGHT_HEIGHT: f32 = TITLE_BAR_HEIGHT_AT_100 - 2. * TRAFFIC_LIGHT_INSET;

fn traffic_light_position(scale: f32) -> Point<Pixels> {
    let bar = scaled_px(TITLE_BAR_HEIGHT_AT_100, scale);
    let top = ((bar - px(TRAFFIC_LIGHT_HEIGHT)) * 0.5).max(px(0.));
    point(px(TRAFFIC_LIGHT_INSET), top)
}

/// The window and minimum sizes for sizes given at 100 % UI scale: both are
/// scaled, then kept inside `available` (the display's usable area, when
/// known) and the minimum never exceeds the window.
fn fit_window(
    desired: Size<f32>,
    min: Size<f32>,
    scale: f32,
    available: Option<Size<Pixels>>,
) -> (Size<Pixels>, Size<Pixels>) {
    let scaled = |value: Size<f32>| {
        size(
            scaled_px(value.width, scale),
            scaled_px(value.height, scale),
        )
    };
    let mut window = scaled(desired);
    if let Some(available) = available {
        window = window.min(&available);
    }
    let min = scaled(min).min(&window);
    (window, min)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_keep_their_size_at_100_percent() {
        let (window, min) = fit_window(size(820., 600.), size(620., 440.), 1.0, None);
        assert_eq!(window, size(px(820.), px(600.)));
        assert_eq!(min, size(px(620.), px(440.)));
    }

    #[test]
    fn windows_grow_with_the_ui_scale() {
        let (window, min) = fit_window(size(420., 520.), size(380., 480.), 1.5, None);
        assert_eq!(window, size(px(630.), px(780.)));
        assert_eq!(min, size(px(570.), px(720.)));
    }

    #[test]
    fn scaled_windows_stay_on_the_display() {
        let display = size(px(1280.), px(760.));
        let (window, min) = fit_window(size(1080., 720.), size(640., 420.), 2.0, Some(display));
        assert_eq!(window, display);
        // A minimum larger than the window would make it unresizable and
        // push it off screen.
        assert_eq!(min, size(px(1280.), px(760.)));

        let (window, min) = fit_window(size(440., 380.), size(300., 220.), 1.25, Some(display));
        assert_eq!(window, size(px(550.), px(475.)));
        assert_eq!(min, size(px(375.), px(275.)));
    }

    #[test]
    fn a_window_beside_another_stays_on_the_screen() {
        let bounds =
            |x, y, width, height| Bounds::new(point(px(x), px(y)), size(px(width), px(height)));
        // The second one, right of the first and below a menu bar.
        let screen = bounds(1000., 24., 1000., 776.);
        let place_among = |anchor, others: &[_]| {
            let placed = beside(anchor, size(px(300.), px(400.)), screen, others);
            assert_eq!(placed.size, size(px(300.), px(400.)));
            (f32::from(placed.left()), f32::from(placed.top()))
        };
        let place = |anchor| place_among(anchor, &[]);
        assert_eq!(place(bounds(1100., 100., 200., 200.)), (1308., 100.));
        assert_eq!(place(bounds(1700., 100., 200., 200.)), (1392., 100.));
        assert_eq!(place(bounds(1100., 700., 200., 200.)), (1308., 400.), "low");
        assert_eq!(place(bounds(1100., -50., 200., 200.)), (1308., 24.), "high");
        let wide = bounds(1100., 100., 800., 200.);
        assert_eq!(place(wide), (1100., 308.), "below it");
        let maximized = bounds(1000., 24., 1000., 776.);
        assert_eq!(place(maximized), (1350., 212.), "over it");

        // Around others that are there already, as long as that is possible.
        let anchor = bounds(1400., 30., 200., 200.);
        let right = bounds(1700., 100., 50., 50.);
        assert_eq!(place_among(anchor, &[right]), (1092., 30.));
        let left = bounds(1100., 100., 50., 50.);
        assert_eq!(place_among(anchor, &[right, left]), (1400., 238.));
        let below = bounds(1400., 300., 50., 50.);
        assert_eq!(place_among(anchor, &[right, left, below]), (1608., 30.));
    }

    #[test]
    fn traffic_lights_stay_centered_in_the_title_bar() {
        // gpui-component's own position at 100 %.
        assert_eq!(traffic_light_position(1.0), point(px(9.), px(9.)));
        assert_eq!(traffic_light_position(2.0), point(px(9.), px(26.)));
        assert_eq!(traffic_light_position(0.75), point(px(9.), px(4.75)));
        let top = traffic_light_position(1.5).y;
        assert_eq!(top * 2. + px(TRAFFIC_LIGHT_HEIGHT), px(51.));
    }

    #[test]
    fn title_bar_options_keep_the_component_defaults() {
        let options = title_bar_window_options(1.0);
        let defaults = TitleBar::window_options();
        assert_eq!(
            options.app_owns_titlebar_drag,
            defaults.app_owns_titlebar_drag
        );
        let (titlebar, default_titlebar) = (options.titlebar.unwrap(), defaults.titlebar.unwrap());
        assert_eq!(
            titlebar.appears_transparent,
            default_titlebar.appears_transparent
        );
        assert_eq!(
            titlebar.traffic_light_position,
            default_titlebar.traffic_light_position
        );
    }
}
