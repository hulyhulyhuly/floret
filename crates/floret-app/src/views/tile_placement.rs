//! Where tiles stand on the desktop: opens one next to another, puts those of linked
//! notes next to each other, and lines up a tile that is moved close to another one or
//! to the edge of the screen.
//!
//! GPUI moves no windows, so the last two work through [`floret_platform::placement`],
//! and only on Windows and macOS.

use std::time::Duration;

use floret_core::model::{NoteGeometry, NoteId, NoteKind};
use floret_platform::placement::{self, ScreenRect, UserInput};
use floret_platform::window_ext::{self, RawWindowHandle, WindowCapabilities};
use gpui_kit::{AnyWindowHandle, App, AsyncWindowContext, Bounds, Pixels, Window, px};

use crate::state::FloretAppGlobal;
use crate::views::beside;
use crate::views::tile::{open_tile_window, restore_tile_window, tile_window_size};
use crate::views::tile_links::TileLinks;

/// Between tiles that stand next to each other. In logical pixels, as is the next one.
const TILE_GAP: f64 = 8.;
/// How far a tile moves by itself when it is let go.
const SNAP_REACH: f64 = 10.;
/// How often to look whether the user has let go of a tile.
const DRAG_CHECK_INTERVAL: Duration = Duration::from_millis(30);

// ----- Following a link ----------------------------------------------------

/// Shows the tile of `id` after a click on a link in the tile of `window`. One that is
/// open already lights up for a moment. Any other opens next to that tile and not where it
/// was last, which may be far away or covered.
pub(super) fn open_tile_beside(id: NoteId, window: &Window, cx: &mut App) {
    let state = FloretAppGlobal::state(cx);
    if state.read(cx).windows.tile_windows.contains_key(&id) {
        TileLinks::shared(cx).update(cx, |links, cx| links.flash(id, cx));
    } else if let Some(geometry) = place_beside(id, window, cx) {
        state.update(cx, |state, cx| state.update_note_geometry(id, geometry, cx));
    }
    open_tile_window(id, cx);
}

/// Where the tile of `id` stands next to the one of `window` without covering others, if
/// that can be told and tiles can be put there.
fn place_beside(id: NoteId, window: &Window, cx: &mut App) -> Option<NoteGeometry> {
    if !WindowCapabilities::current().placement {
        return None;
    }
    let display = window.display(cx)?;
    let (geometry, size, tiles) = {
        let state = FloretAppGlobal::state(cx).read(cx);
        let note = state.note(id)?;
        let geometry = note.geometry.sanitized();
        let size = tile_window_size(geometry, note.shaded, state.config().ui_scale);
        let tiles: Vec<_> = state.windows.tile_windows.values().copied().collect();
        (geometry, size, tiles)
    };
    // Those on another display do not count. If its scale is another one, too, their bounds
    // only seem to be in the way.
    let bounds_here = |tile: AnyWindowHandle, cx: &mut App| -> Option<Bounds<Pixels>> {
        let here = tile.update(cx, |_, window, cx| {
            let is_here = window.display(cx)?.id() == display.id();
            is_here.then(|| window.window_bounds().get_bounds())
        });
        // Not for the tile of `window`, which is in use.
        here.ok()?
    };
    let others: Vec<_> = tiles
        .into_iter()
        .filter_map(|tile| bounds_here(tile, cx))
        .collect();
    let anchor = window.window_bounds().get_bounds();
    let place = beside(anchor, size, display.visible_bounds(), &others).origin;
    Some(NoteGeometry {
        x: place.x.into(),
        y: place.y.into(),
        ..geometry
    })
}

// ----- The windows of tiles ------------------------------------------------

/// The windows of all open tiles but the one of `id`, for what GPUI cannot do.
pub(super) fn other_tiles(id: NoteId, cx: &mut App) -> Vec<(NoteId, RawWindowHandle)> {
    let state = FloretAppGlobal::state(cx).read(cx);
    let ids: Vec<_> = state.windows.tile_windows.keys().copied().collect();
    ids.into_iter()
        .filter(|other| *other != id)
        .filter_map(|other| Some((other, tile_handle(other, cx)?)))
        .collect()
}

fn tile_handle(id: NoteId, cx: &mut App) -> Option<RawWindowHandle> {
    let state = FloretAppGlobal::state(cx).read(cx);
    let window = *state.windows.tile_windows.get(&id)?;
    let handle = window.update(cx, |_, window, _| window_ext::raw_handle(window));
    handle.ok()?.ok()
}

// ----- Gathering -----------------------------------------------------------

/// Puts the tiles of the notes linked with `source` next to its own, the one of
/// `window`, and opens those that are closed.
pub(super) fn gather_linked_tiles(source: NoteId, window: &mut Window, cx: &mut App) {
    let state = FloretAppGlobal::state(cx);
    let linked: Vec<_> = {
        let state = state.read(cx);
        let linked = state.linked_with(source).iter();
        linked
            .filter_map(|linked| state.note(linked.id))
            // Those pinned to the desktop stay behind other windows.
            .map(|note| (note.id, note.kind != NoteKind::Tile))
            .collect()
    };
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
                // SAFETY: GPUI destroys windows only on this thread, inside
                // updates, and nothing runs between taking the handles above and
                // this call, so the windows are still alive.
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

// ----- Snapping ------------------------------------------------------------

/// Lines up the tile of `id`, the one of `window`, with what is near when the user lets
/// go of it. An experiment, off by default
/// ([`AppConfig::tile_snapping`](floret_core::config::AppConfig::tile_snapping)).
///
/// To be called when they press the mouse button on the tile, which is how a drag begins.
/// Its moves would not tell: Windows can be set to move a window only once, at the end,
/// and then nothing distinguishes that from a move by another program.
pub(super) fn snap_after_drag(id: NoteId, window: &mut Window, cx: &mut App) {
    if !FloretAppGlobal::state(cx).read(cx).config().tile_snapping {
        return;
    }
    let before = window.bounds();
    window
        .spawn(cx, async move |cx| {
            let input = drag_ended(cx).await;
            let is_moved = cx.update(|window, _| {
                let now = window.bounds();
                // Another size means that the tile was resized, or dropped where the
                // system does that. A screen with another scale changes it, too, but
                // by less than a pixel.
                let grown = now.size - before.size;
                let is_same_size = grown.width.abs() < px(1.) && grown.height.abs() < px(1.);
                now.origin != before.origin && is_same_size
            });
            if is_moved.unwrap_or(false) && !input.place_freely {
                snap(id, cx);
            }
        })
        .detach();
}

/// Waits until the user has let go of the mouse button and it is known where the window
/// is then. Tells what else they were doing when they let go.
async fn drag_ended(cx: &AsyncWindowContext) -> UserInput {
    let executor = cx.background_executor();
    loop {
        executor.timer(DRAG_CHECK_INTERVAL).await;
        let input = placement::user_input();
        if input.button || input.in_move_loop {
            continue;
        }
        executor.timer(placement::SETTLE_TIME).await;
        // Otherwise the next drag has begun.
        if !placement::user_input().button {
            return input;
        }
    }
}

/// Lines up the tile of `id`, the one of the window of `cx`.
///
/// Must run outside of updates; see [`placement`].
fn snap(id: NoteId, cx: &mut AsyncWindowContext) {
    let handles = cx.update(|window, cx| {
        let tile = window_ext::raw_handle(window).ok()?;
        Some((tile, other_tiles(id, cx)))
    });
    let Ok(Some((tile, others))) = handles else {
        return;
    };
    // SAFETY: as in `gather_linked_tiles`.
    if let Err(error) = unsafe { line_up(tile, &others) } {
        tracing::warn!(%error, "could not line up the tile");
    }
}

/// Moves `tile` a little, so that it stands well among `others` and on the screen.
///
/// Must run outside of updates; see [`placement`].
///
/// # Safety
///
/// As for [`placement::placement`], for all of the windows.
unsafe fn line_up(
    tile: RawWindowHandle,
    others: &[(NoteId, RawWindowHandle)],
) -> floret_platform::Result<()> {
    // SAFETY: forwarded from this function's own contract.
    let let_go = unsafe { placement::placement(tile) }?;
    let others = others
        .iter()
        // SAFETY: as above.
        .map(|(_, other)| Ok(unsafe { placement::placement(*other) }?.window))
        .collect::<floret_platform::Result<Vec<_>>>()?;
    let reach = SNAP_REACH * let_go.logical_pixel;
    let gap = TILE_GAP * let_go.logical_pixel;
    if let Some(place) = placement::snapped(let_go.window, &others, let_go.screen, reach, gap) {
        // SAFETY: as above.
        unsafe { placement::move_window(tile, place, false) }?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use gpui_kit::{AppContext as _, TestAppContext};

    use super::*;
    use crate::test_app::{TestApp, close};

    #[gpui_kit::test]
    fn a_link_opens_a_tile_next_to_the_one_it_is_in(cx: &mut TestAppContext) {
        let app = TestApp::start(&["first", "second", "third"], cx);
        let place = |index: usize, cx: &TestAppContext| {
            let id = app.notes[index];
            let geometry =
                |state: &crate::state::AppState| state.note(id).map(|note| note.geometry);
            app.state
                .read_with(cx, |state, _| geometry(state))
                .expect("the note")
        };
        let tile = app.open_tile(app.notes[0], cx);
        let follow_link = |index: usize, cx: &mut TestAppContext| {
            let id = app.notes[index];
            cx.update_window(tile, |_, window, cx| open_tile_beside(id, window, cx))
                .expect("the tile is open");
            cx.run_until_parked();
        };
        let before = [1, 2].map(|index| place(index, cx));

        follow_link(1, cx);
        follow_link(2, cx);
        let (first, second, third) = (place(0, cx), place(1, cx), place(2, cx));
        if WindowCapabilities::current().placement {
            assert_eq!((second.x, second.y), (first.x + first.width + 8., first.y));
            assert_ne!(
                (third.x, third.y),
                (second.x, second.y),
                "not over the second"
            );
        } else {
            assert_eq!([second, third], before);
        }

        // One that is open stays where it is.
        follow_link(1, cx);
        assert_eq!(place(1, cx), second);
        let in_front = cx.update(|cx| cx.active_window());
        let windows = app
            .state
            .read_with(cx, |state, _| state.windows.tile_windows.clone());
        assert_eq!(in_front, windows.get(&app.notes[1]).copied());
        close(tile, cx);
    }

    #[gpui_kit::test]
    fn gathering_opens_the_tiles_of_all_linked_notes(cx: &mut TestAppContext) {
        let app = TestApp::start(&["first", "second", "third", "fourth"], cx);
        let [first, second, third, fourth] = app.notes[..] else {
            panic!("four notes");
        };
        app.state.update(cx, |state, cx| {
            state.toggle_note_link(first, second, cx);
            state.toggle_note_link(third, first, cx);
        });
        let tile = app.open_tile(first, cx);
        cx.update_window(tile, |_, window, cx| gather_linked_tiles(first, window, cx))
            .expect("the tile is open");
        cx.run_until_parked();
        let is_open = app.state.read_with(cx, |state, _| {
            [first, second, third, fourth].map(|id| state.windows.tile_windows.contains_key(&id))
        });
        assert_eq!(is_open, [true, true, true, false]);
        let in_front = cx.update(|cx| cx.active_window());
        assert_eq!(in_front, Some(tile), "keeps the focus");
    }
}
