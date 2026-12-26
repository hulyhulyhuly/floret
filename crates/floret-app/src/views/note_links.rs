//! Links between notes, wherever they are shown: in the text of a note, as a chip on
//! a tile, or in a menu.
//!
//! A click stays in the kind of window that the link is in. With Ctrl (⌘ on a Mac) it
//! goes to the other kind: from the main window to a tile and back.

use floret_core::i18n::TextKey;
use floret_core::links::{FoundNote, LinkDirection, LinkTarget};
use floret_core::model::NoteId;
use gpui_kit::component::Icon;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::{App, ClickEvent, SharedString, Window};

use crate::assets::Lucide;
use crate::state::{AppState, FloretAppGlobal, LinkChange};
use crate::text::{AppText, tr, tr_app, tr_app_fmt};
use crate::views::tile::open_tile_window;
use crate::views::tile_placement::open_tile_beside;

/// Titles are cut to this many characters in menus, which do not do it.
const MENU_TITLE_CHARS: usize = 32;

/// The kind of window that a link is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LinkPlace {
    MainWindow,
    Tile,
}

/// Shows `id` after a click on a link to it in `place`. `elsewhere` is whether it goes
/// to the other kind of window; see [`goes_elsewhere`].
pub(crate) fn go_to_note(
    id: NoteId,
    place: LinkPlace,
    elsewhere: bool,
    window: &Window,
    cx: &mut App,
) {
    match (place, elsewhere) {
        (LinkPlace::Tile, false) => open_tile_beside(id, window, cx),
        (LinkPlace::MainWindow, true) => open_tile_window(id, cx),
        (LinkPlace::MainWindow, false) | (LinkPlace::Tile, true) => {
            crate::commands::show_in_main_window(id, cx);
        }
    }
}

pub(crate) fn goes_elsewhere(event: &ClickEvent, cx: &App) -> bool {
    event.modifiers().secondary(cx)
}

/// Follows a link that was clicked in the text of the note `source`: to another note,
/// or out of the app.
pub(crate) fn follow_link(
    url: &str,
    source: Option<NoteId>,
    place: LinkPlace,
    event: &ClickEvent,
    window: &Window,
    cx: &mut App,
) {
    if !(event.standard_click() || event.is_middle_click()) {
        return;
    }
    let Some(target) = LinkTarget::from_url(url) else {
        cx.open_url(url);
        return;
    };
    let state = FloretAppGlobal::state(cx);
    let found = source.map_or(FoundNote::Nothing, |source| {
        state.read(cx).find_linked(&target, source)
    });
    let message = match (found, &target) {
        (FoundNote::One(id), _) => {
            go_to_note(id, place, goes_elsewhere(event, cx), window, cx);
            return;
        }
        (FoundNote::Several, LinkTarget::Title(title)) => {
            tr_app_fmt(cx, AppText::LinkIsAmbiguous, &[("title", title)])
        }
        (FoundNote::Several | FoundNote::Nothing, _) => {
            tr_app(cx, AppText::LinkLeadsNowhere).to_owned()
        }
    };
    state.update(cx, |state, cx| state.toast(message, true, cx));
}

/// Links `source` to `target`, or takes that link back. `says_so` is for windows in which
/// nothing else shows what has happened.
pub(crate) fn toggle_link(source: NoteId, target: NoteId, says_so: bool, cx: &mut App) {
    let untitled = tr(cx, TextKey::Untitled);
    let state = FloretAppGlobal::state(cx);
    state.update(cx, |state, cx| {
        let text = match state.toggle_note_link(source, target, cx) {
            Some(LinkChange::Made) if says_so => AppText::LinkedToNote,
            Some(LinkChange::Removed) if says_so => AppText::LinkRemoved,
            // Always, or else it looks as if the click had got lost.
            Some(LinkChange::InText) => AppText::LinkIsInText,
            _ => return,
        };
        let Some(target) = state.note(target) else {
            return;
        };
        let title = target.display_title(untitled);
        let message = state.text_fmt(text, &[("title", &title)]);
        state.toast(message, false, cx);
    });
}

/// Which way a link goes, without words or color. Not a character: fonts that lack arrows
/// have them replaced by those of others, which does not always work.
pub(crate) fn arrow(direction: LinkDirection) -> Lucide {
    match direction {
        LinkDirection::Outgoing => Lucide::MoveRight,
        LinkDirection::Incoming => Lucide::MoveLeft,
        LinkDirection::Both => Lucide::MoveHorizontal,
    }
}

/// A linked note, ready to be shown.
pub(crate) struct LinkedRow {
    pub id: NoteId,
    pub direction: LinkDirection,
    pub title: String,
    /// All there is to say about the link.
    pub hint: SharedString,
}

/// The notes linked with `id`, in the order of [`AppState::linked_with`].
pub(crate) fn linked_rows(id: NoteId, state: &AppState) -> Vec<LinkedRow> {
    let untitled = state.locale().tr(TextKey::Untitled);
    let linked = state.linked_with(id).iter();
    linked
        .filter_map(|linked| {
            let title = state.note(linked.id)?.display_title(untitled);
            let text = match linked.direction {
                LinkDirection::Outgoing => AppText::LinkGoesTo,
                LinkDirection::Incoming => AppText::LinkComesFrom,
                LinkDirection::Both => AppText::LinkGoesBothWays,
            };
            let hint = state.text_fmt(text, &[("title", &title)]);
            let hint = match &linked.label {
                Some(label) => format!("{hint} · {label}"),
                None => hint,
            };
            Some(LinkedRow {
                id: linked.id,
                direction: linked.direction,
                title,
                hint: hint.into(),
            })
        })
        .collect()
}

/// The notes linked with `id`, each of them a way there: first those it links to, then
/// those that only link to it.
pub(crate) fn linked_note_items(
    menu: PopupMenu,
    id: NoteId,
    place: LinkPlace,
    cx: &App,
) -> PopupMenu {
    let rows = linked_rows(id, FloretAppGlobal::state(cx).read(cx));
    let (incoming, outgoing): (Vec<_>, Vec<_>) = rows
        .into_iter()
        .partition(|row| row.direction == LinkDirection::Incoming);
    [
        (AppText::LinksTo, outgoing),
        (AppText::LinkedFrom, incoming),
    ]
    .into_iter()
    .filter(|(_, rows)| !rows.is_empty())
    .fold(menu, |menu, (heading, rows)| {
        let menu = menu.label(tr_app(cx, heading));
        rows.into_iter().fold(menu, |menu, row| {
            let id = row.id;
            menu.item(
                PopupMenuItem::new(shortened(&row.title))
                    .icon(Icon::new(arrow(row.direction)))
                    .on_click(move |event, window, cx| {
                        go_to_note(id, place, goes_elsewhere(event, cx), window, cx);
                    }),
            )
        })
    })
}

/// `title` for a menu.
pub(crate) fn shortened(title: &str) -> SharedString {
    match title.char_indices().nth(MENU_TITLE_CHARS) {
        Some((end, _)) => format!("{}…", title[..end].trim_end()).into(),
        None => title.to_owned().into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_titles_are_cut_in_menus() {
        let longest = "字".repeat(MENU_TITLE_CHARS);
        assert_eq!(shortened(&longest), longest);
        assert_eq!(shortened(&format!("{longest}字")), format!("{longest}…"));
    }
}
