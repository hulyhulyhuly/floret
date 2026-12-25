//! Where tiles stand on the desktop: puts those of linked notes next to each other,
//! and lines up a tile that is moved close to another one or to the edge of the
//! screen.
//!
//! GPUI moves no windows, so both work through [`floret_platform::placement`], and
//! only on Windows and macOS.

use std::mem;
use std::time::Duration;

use floret_core::links::linked_notes;
use floret_core::model::{NoteId, NoteKind};
use floret_platform::placement::{self, Held, ScreenRect};
use floret_platform::window_ext::{self, RawWindowHandle};
use gpui_kit::{App, AsyncWindowContext, Context, Pixels, Size, Subscription, Task, Window};

use crate::state::FloretAppGlobal;
use crate::views::tile::restore_tile_window;

/// Between tiles that stand next to each other. In logical pixels, as is the next one.
const TILE_GAP: f64 = 8.;
/// How far a tile moves by itself when it is let go.
const SNAP_REACH: f64 = 10.;
/// How often to look whether the user has let go of a tile.
const RELEASE_CHECK_INTERVAL: Duration = Duration::from_millis(30);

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

/// Lines a tile up with what is near when the user lets go of it. An experiment, off
/// by default ([`AppConfig::tile_snapping`](floret_core::config::AppConfig::tile_snapping)).
pub(crate) struct TileSnapping {
    note_id: NoteId,
    /// Tells moving the tile from resizing it.
    size: Size<Pixels>,
    /// Waits until the user lets go; the next move replaces it.
    release: Option<Task<()>>,
    _subscription: Subscription,
}

impl TileSnapping {
    pub(crate) fn new(note_id: NoteId, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            note_id,
            size: window.viewport_size(),
            release: None,
            _subscription: cx.observe_window_bounds(window, Self::on_bounds_changed),
        }
    }

    fn on_bounds_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let size = window.viewport_size();
        let is_move = mem::replace(&mut self.size, size) == size;
        let is_on = FloretAppGlobal::state(cx).read(cx).config().tile_snapping;
        self.release = None;
        // Without the button, it is the keyboard or another program that moves the
        // tile, and they mean what they say.
        if !is_on || !is_move || !placement::held().button {
            return;
        }
        let id = self.note_id;
        self.release = Some(cx.spawn_in(window, async move |_, cx| {
            if !button_released(cx).await.alt {
                snap(id, cx);
            }
        }));
    }
}

/// Waits until the user lets go of the mouse button. Tells what is still held then.
async fn button_released(cx: &AsyncWindowContext) -> Held {
    loop {
        cx.background_executor().timer(RELEASE_CHECK_INTERVAL).await;
        let held = placement::held();
        if !held.button {
            return held;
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
    use crate::test_app::TestApp;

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
