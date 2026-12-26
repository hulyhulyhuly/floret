//! The JSON shapes of notes and operation results.
//!
//! Field for field the same as `floret-cli --json` prints, so a note read
//! through MCP and one read through the CLI look identical to an agent.

use chrono::{DateTime, Utc};
use floret_core::links::{LinkDirection, LinkOrigin, LinkedNote};
use floret_core::model::{Note, NoteColor, NoteId, NoteKind};
use serde::{Deserialize, Serialize};

use crate::note_id::{short_id, unique_prefix_len};

/// Where a tile sits among other windows, as the app's tile toolbar sets it.
/// Stored as two note fields, `kind` (desktop) and `always_on_top`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Layer {
    /// An ordinary window.
    Normal,
    /// Floats above other windows.
    #[serde(alias = "always_on_top")]
    AlwaysOnTop,
    /// Pinned to the desktop, below other windows.
    Desktop,
}

impl Layer {
    pub fn of(kind: NoteKind, always_on_top: bool) -> Self {
        match (kind, always_on_top) {
            (NoteKind::Tile, _) => Self::Desktop,
            (NoteKind::Sticky, true) => Self::AlwaysOnTop,
            (NoteKind::Sticky, false) => Self::Normal,
        }
    }

    /// The note fields encoding this layer: `(kind, always_on_top)`.
    pub const fn note_fields(self) -> (NoteKind, bool) {
        match self {
            Self::Normal => (NoteKind::Sticky, false),
            Self::AlwaysOnTop => (NoteKind::Sticky, true),
            Self::Desktop => (NoteKind::Tile, false),
        }
    }
}

/// How notes are named in output: the shortest id prefix that tells every
/// note of the library apart (at least eight digits), as Git abbreviates
/// commits.
#[derive(Debug, Clone, Copy)]
pub struct ShortIds {
    len: usize,
}

/// Eight hex digits: UUIDv7 ids of notes created within about a minute of
/// each other share them, so [`ShortIds`] grows past this as needed.
const SHORT_ID_MIN_LEN: usize = 8;

impl ShortIds {
    pub fn for_notes(notes: &[Note]) -> Self {
        let ids: Vec<NoteId> = notes.iter().map(|note| note.id).collect();
        Self {
            len: unique_prefix_len(&ids, SHORT_ID_MIN_LEN),
        }
    }

    pub fn of(self, id: NoteId) -> String {
        short_id(id, self.len)
    }
}

/// A note in listings: everything but the body.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NoteSummary {
    pub id: String,
    pub short_id: String,
    /// The title the app shows; `null` for a note it calls "Untitled".
    pub title: Option<String>,
    /// The explicit title, if one was set (else the title comes from the body).
    pub title_override: Option<String>,
    /// `null` for uncategorized notes.
    pub category: Option<String>,
    pub color: NoteColor,
    pub pinned: bool,
    pub tile_open: bool,
    pub layer: Layer,
    pub excerpt: String,
    pub created_at: String,
    /// Pass back as `if_unmodified_since` to refuse lost updates.
    pub updated_at: String,
}

/// Characters of body text in [`NoteSummary::excerpt`].
const EXCERPT_CHARS: usize = 120;

impl NoteSummary {
    pub fn new(note: &Note, short_ids: ShortIds) -> Self {
        let title = note.display_title("");
        Self {
            id: note.id.to_string(),
            short_id: short_ids.of(note.id),
            title: (!title.is_empty()).then_some(title),
            title_override: note.title_override.clone(),
            category: (!note.category.is_empty()).then(|| note.category.clone()),
            color: note.color,
            pinned: note.pinned,
            tile_open: note.tile_open,
            layer: Layer::of(note.kind, note.always_on_top),
            excerpt: note.excerpt(EXCERPT_CHARS),
            created_at: rfc3339(note.created_at),
            updated_at: rfc3339(note.updated_at),
        }
    }
}

/// A note with its body.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NoteDetail {
    #[serde(flatten)]
    pub summary: NoteSummary,
    pub body: String,
}

impl NoteDetail {
    pub fn new(note: &Note, short_ids: ShortIds) -> Self {
        Self {
            summary: NoteSummary::new(note, short_ids),
            body: note.body.clone(),
        }
    }
}

/// Notes matching a filter, and how many matched before the limit.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NoteList {
    pub notes: Vec<NoteSummary>,
    pub total: usize,
}

/// Result of `create_note`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Created {
    pub note: NoteDetail,
    pub gui_notified: bool,
}

/// Result of an edit (`update_note`, `append_note`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Edited {
    pub note: NoteDetail,
    /// `false` when the request matched what was already stored; nothing was
    /// written then.
    pub changed: bool,
    pub gui_notified: bool,
}

/// Result of `delete_note`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Deleted {
    pub id: String,
    pub short_id: String,
    /// `false`: the note went to the OS trash and can be restored from there.
    pub permanent: bool,
    pub gui_notified: bool,
}

/// Result of `open_tile` and `close_tile`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TileChanged {
    pub note: NoteSummary,
    pub changed: bool,
    pub gui_notified: bool,
}

/// A note at the other end of a link.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LinkRow {
    pub direction: LinkDirection,
    pub origin: LinkOrigin,
    pub label: Option<String>,
    pub note: NoteSummary,
}

impl LinkRow {
    /// `note` is the one that `linked` names.
    pub fn new(linked: &LinkedNote, note: &Note, short_ids: ShortIds) -> Self {
        Self {
            direction: linked.direction,
            origin: linked.origin,
            label: linked.label.clone(),
            note: NoteSummary::new(note, short_ids),
        }
    }
}

/// Result of `list_links`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LinkList {
    pub note: NoteSummary,
    pub links: Vec<LinkRow>,
    pub total: usize,
}

/// Result of `link_notes` and `unlink_notes`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LinkChanged {
    /// The note the link starts at.
    pub note: NoteSummary,
    pub target: NoteSummary,
    pub changed: bool,
    /// Whether the text of the note links to the target, which only an edit changes.
    pub linked_in_text: bool,
    pub gui_notified: bool,
}

/// Result of `open_note`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Focused {
    pub id: String,
    pub short_id: String,
    pub gui_notified: bool,
}

/// A category and how many notes it holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CategoryRow {
    pub name: String,
    pub note_count: usize,
}

/// Result of `list_categories`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CategoryList {
    pub categories: Vec<CategoryRow>,
    pub uncategorized_count: usize,
}

/// Result of `get_info`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Info {
    pub version: &'static str,
    pub config_path: String,
    pub data_dir: String,
    pub note_count: usize,
    pub category_count: usize,
    pub open_tile_count: usize,
    pub read_only: bool,
}

/// The form every time is printed in, and what `if_unmodified_since` takes:
/// RFC 3339 in UTC with as many fractional digits as needed to round-trip.
pub fn rfc3339(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true)
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    #[test]
    fn summaries_describe_notes_like_the_cli() {
        let mut note = Note::new("# Groceries\n\n- [ ] milk\n");
        note.category = "Home".into();
        note.kind = NoteKind::Tile;
        note.tile_open = true;
        let summary = NoteSummary::new(&note, ShortIds::for_notes(std::slice::from_ref(&note)));
        assert_eq!(summary.title.as_deref(), Some("Groceries"));
        assert_eq!(summary.category.as_deref(), Some("Home"));
        assert_eq!(summary.layer, Layer::Desktop);
        assert_eq!(summary.short_id.len(), SHORT_ID_MIN_LEN);
        assert!(
            note.id
                .to_string()
                .replace('-', "")
                .starts_with(&summary.short_id)
        );

        let json = serde_json::to_value(&summary).expect("json");
        assert_eq!(json["color"], "yellow");
        assert_eq!(json["layer"], "desktop");
        let untitled =
            serde_json::to_value(NoteSummary::new(&Note::new(""), ShortIds::for_notes(&[])))
                .expect("json");
        assert_eq!(untitled["title"], Value::Null);
        assert_eq!(untitled["category"], Value::Null);
    }

    #[test]
    fn details_flatten_the_summary_and_add_the_body() {
        let note = Note::new("# Title\n\nBody");
        let json =
            serde_json::to_value(NoteDetail::new(&note, ShortIds::for_notes(&[]))).expect("json");
        assert_eq!(json["body"], "# Title\n\nBody");
        assert_eq!(json["title"], "Title");
        assert_eq!(json["id"], note.id.to_string());
    }

    #[test]
    fn layers_round_trip_through_note_fields_and_json() {
        for layer in [Layer::Normal, Layer::AlwaysOnTop, Layer::Desktop] {
            let (kind, on_top) = layer.note_fields();
            assert_eq!(Layer::of(kind, on_top), layer);
            let json = serde_json::to_value(layer).expect("json");
            assert_eq!(serde_json::from_value::<Layer>(json).expect("back"), layer);
        }
        assert_eq!(Layer::of(NoteKind::Tile, true), Layer::Desktop);
        assert_eq!(
            serde_json::to_value(Layer::AlwaysOnTop).expect("json"),
            "always-on-top"
        );
        assert_eq!(
            serde_json::from_value::<Layer>("always_on_top".into()).expect("alias"),
            Layer::AlwaysOnTop
        );
    }

    #[test]
    fn times_round_trip_with_full_precision() {
        let time = DateTime::parse_from_rfc3339("2026-02-01T10:00:00.123456789Z")
            .expect("time")
            .with_timezone(&Utc);
        let text = rfc3339(time);
        assert_eq!(text, "2026-02-01T10:00:00.123456789Z");
        assert_eq!(
            DateTime::parse_from_rfc3339(&text).expect("parse"),
            time,
            "a printed time compares equal to the stored one"
        );
    }
}
