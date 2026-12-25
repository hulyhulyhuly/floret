//! Domain model for notes, desktop tiles and categories.

use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{CoreError, Result};
use crate::links::NoteLink;

/// Identifier of a note.
///
/// Backed by a UUIDv7 so ids sort by creation time, which keeps on-disk
/// listings and sync diffs naturally ordered without an extra index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NoteId(Uuid);

impl NoteId {
    pub fn new() -> Self {
        Self(Uuid::now_v7())
    }

    pub const fn as_uuid(&self) -> &Uuid {
        &self.0
    }

    /// The first `len` digits of the id's lowercase, hyphen-free hex form
    /// (all 32 if `len` is larger): an abbreviation in the style of Git's
    /// short hashes, which [`resolve_note_id`] accepts back. See
    /// [`unique_prefix_len`] for a length that keeps a list unambiguous.
    pub fn short(&self, len: usize) -> String {
        let mut hex = self.0.simple().to_string();
        hex.truncate(len);
        hex
    }
}

/// How far an edit moves [`Note::updated_at`] at the very least, so two
/// versions of a note never carry the same timestamp.
pub(crate) const MIN_EDIT_STEP: TimeDelta = TimeDelta::milliseconds(1);

/// Fewest hex digits [`resolve_note_id`] accepts as an id prefix.
pub const NOTE_ID_PREFIX_MIN_LEN: usize = 4;

/// Why [`resolve_note_id`] found no single note.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NoteIdLookupError {
    /// Neither a UUID nor a prefix of at least [`NOTE_ID_PREFIX_MIN_LEN`]
    /// hex digits.
    #[error("{0:?} is not a note id or a prefix of at least 4 hex digits")]
    Invalid(String),
    #[error("no note matches {0:?}")]
    NotFound(String),
    /// Several notes share the prefix; `candidates` is sorted.
    #[error("{query:?} matches {} notes; give more of the id", candidates.len())]
    Ambiguous {
        query: String,
        candidates: Vec<NoteId>,
    },
}

/// Resolves `query` to one of `ids` (e.g. every note of a library).
///
/// `query` is, ignoring case and surrounding whitespace, either a full UUID
/// in any form `uuid` parses, or a prefix of at least
/// [`NOTE_ID_PREFIX_MIN_LEN`] hex digits of the canonical hyphenated form
/// (`0193a4b2-c3`) or of the hyphen-free form (`0193a4b2c3`). A full UUID
/// must be one of `ids`; a prefix must match exactly one of them.
///
/// Note ids are UUIDv7, whose leading digits encode the creation time, so
/// notes created close together share long prefixes: abbreviate with
/// [`unique_prefix_len`] rather than a fixed length.
pub fn resolve_note_id(
    query: &str,
    ids: impl IntoIterator<Item = NoteId>,
) -> Result<NoteId, NoteIdLookupError> {
    let query = query.trim();
    if let Ok(uuid) = Uuid::parse_str(query) {
        let wanted = NoteId(uuid);
        return ids
            .into_iter()
            .any(|id| id == wanted)
            .then_some(wanted)
            .ok_or_else(|| NoteIdLookupError::NotFound(query.to_owned()));
    }

    let needle = query.to_ascii_lowercase();
    let hex_digits = needle.chars().filter(char::is_ascii_hexdigit).count();
    let well_formed = needle.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
        && hex_digits >= NOTE_ID_PREFIX_MIN_LEN;
    if !well_formed {
        return Err(NoteIdLookupError::Invalid(query.to_owned()));
    }
    let hyphenated = needle.contains('-');
    let mut candidates: Vec<NoteId> = ids
        .into_iter()
        .filter(|id| {
            let mut buffer = Uuid::encode_buffer();
            let text = if hyphenated {
                id.0.hyphenated().encode_lower(&mut buffer)
            } else {
                id.0.simple().encode_lower(&mut buffer)
            };
            text.starts_with(&needle)
        })
        .collect();
    candidates.sort_unstable();
    candidates.dedup();
    match candidates.as_slice() {
        [] => Err(NoteIdLookupError::NotFound(query.to_owned())),
        [only] => Ok(*only),
        _ => Err(NoteIdLookupError::Ambiguous {
            query: query.to_owned(),
            candidates,
        }),
    }
}

/// The shortest [`NoteId::short`] length that tells every id in `ids` apart,
/// and at least `min_len` (and [`NOTE_ID_PREFIX_MIN_LEN`]); at most 32.
pub fn unique_prefix_len(ids: &[NoteId], min_len: usize) -> usize {
    let mut hex: Vec<String> = ids.iter().map(|id| id.short(32)).collect();
    hex.sort_unstable();
    hex.dedup();
    let longest_shared = hex
        .windows(2)
        .map(|pair| {
            pair[0]
                .bytes()
                .zip(pair[1].bytes())
                .take_while(|(a, b)| a == b)
                .count()
        })
        .max()
        .unwrap_or(0);
    let floor = min_len.clamp(NOTE_ID_PREFIX_MIN_LEN, 32);
    (longest_shared + 1).clamp(floor, 32)
}

impl Default for NoteId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for NoteId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

impl FromStr for NoteId {
    type Err = uuid::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Uuid::parse_str(s).map(Self)
    }
}

/// Built-in note palette. Rendering maps each variant to theme-aware colors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteColor {
    #[default]
    Yellow,
    Green,
    Blue,
    Pink,
    Purple,
    Gray,
}

impl NoteColor {
    /// Every color in palette order, for color pickers.
    pub const ALL: [Self; 6] = [
        Self::Yellow,
        Self::Green,
        Self::Blue,
        Self::Pink,
        Self::Purple,
        Self::Gray,
    ];
}

/// How a note is presented on the desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteKind {
    /// Floating sticky note window.
    #[default]
    Sticky,
    /// Borderless tile pinned to the desktop layer.
    Tile,
}

/// Editor layout: Markdown source, rendered preview, or both side by side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewMode {
    Edit,
    #[default]
    Split,
    Preview,
}

impl ViewMode {
    pub const ALL: [Self; 3] = [Self::Edit, Self::Split, Self::Preview];
}

/// Window geometry in logical pixels, persisted so notes reopen in place.
/// Missing fields fall back to the defaults.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NoteGeometry {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Default for NoteGeometry {
    fn default() -> Self {
        Self {
            x: 120.0,
            y: 120.0,
            width: 320.0,
            height: 280.0,
        }
    }
}

impl NoteGeometry {
    /// Replaces values no window system can honor (non-finite coordinates,
    /// non-positive sizes) with defaults. JSON cannot represent NaN or
    /// infinity, so persisting such values would corrupt the sidecar file.
    pub fn sanitized(self) -> Self {
        let defaults = Self::default();
        let coordinate =
            |value: f32, fallback: f32| if value.is_finite() { value } else { fallback };
        let size = |value: f32, fallback: f32| {
            if value.is_finite() && value > 0.0 {
                value
            } else {
                fallback
            }
        };
        Self {
            x: coordinate(self.x, defaults.x),
            y: coordinate(self.y, defaults.y),
            width: size(self.width, defaults.width),
            height: size(self.height, defaults.height),
        }
    }
}

/// A validated, user-visible category name.
///
/// Surrounding whitespace is trimmed. The result must be 1 to
/// [`CategoryName::MAX_CHARS`] characters and contain no path separators,
/// `..` or control characters, so a category can never be abused as a path
/// fragment should a future layout map categories to folders.
///
/// The empty string is *not* a valid name: notes use it to mean
/// "Uncategorized", which is not a category that can be created or renamed.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct CategoryName(String);

impl CategoryName {
    /// Maximum length in Unicode scalar values (not bytes), so CJK names get
    /// the same budget as Latin ones.
    pub const MAX_CHARS: usize = 64;

    pub fn new(raw: &str) -> Result<Self> {
        let name = raw.trim();
        let valid = !name.is_empty()
            && name.chars().count() <= Self::MAX_CHARS
            && !name.contains(['/', '\\'])
            && !name.contains("..")
            && !name.chars().any(char::is_control);
        if valid {
            Ok(Self(name.to_owned()))
        } else {
            Err(CoreError::InvalidCategory(raw.to_owned()))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

impl fmt::Display for CategoryName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for CategoryName {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl FromStr for CategoryName {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self> {
        Self::new(s)
    }
}

impl TryFrom<String> for CategoryName {
    type Error = CoreError;

    fn try_from(value: String) -> Result<Self> {
        Self::new(&value)
    }
}

impl From<CategoryName> for String {
    fn from(value: CategoryName) -> Self {
        value.0
    }
}

/// A Markdown note.
///
/// Every field added after the first release carries `#[serde(default)]` so
/// older serialized notes keep loading.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub id: NoteId,
    /// Markdown source; the single source of truth for the note's content.
    pub body: String,
    #[serde(default)]
    pub kind: NoteKind,
    #[serde(default)]
    pub color: NoteColor,
    #[serde(default)]
    pub geometry: NoteGeometry,
    #[serde(default)]
    pub always_on_top: bool,
    /// Category name; the empty string means "Uncategorized". Non-empty
    /// values are expected to satisfy [`CategoryName`].
    #[serde(default)]
    pub category: String,
    /// Pinned notes sort first in the sidebar list.
    #[serde(default)]
    pub pinned: bool,
    /// Whether a desktop tile window was open for this note, so tiles can be
    /// restored on the next launch.
    #[serde(default)]
    pub tile_open: bool,
    /// Whether the note's desktop tile is rolled up to its header bar.
    /// `geometry` then keeps the unshaded height, which rolling the tile
    /// down restores; see [`Note::geometry_from_window`].
    #[serde(default)]
    pub shaded: bool,
    /// Explicit title. Blank values are ignored in favor of the title derived
    /// from the body; see [`Note::display_title`].
    #[serde(default)]
    pub title_override: Option<String>,
    /// Links to other notes, in the order they were made. Change them with
    /// [`Note::link_to`] and [`Note::unlink_from`].
    #[serde(default)]
    pub links: Vec<NoteLink>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Note {
    pub fn new(body: impl Into<String>) -> Self {
        let now = Utc::now();
        Self {
            id: NoteId::new(),
            body: body.into(),
            kind: NoteKind::default(),
            color: NoteColor::default(),
            geometry: NoteGeometry::default(),
            always_on_top: false,
            category: String::new(),
            pinned: false,
            tile_open: false,
            shaded: false,
            title_override: None,
            links: Vec::new(),
            created_at: now,
            updated_at: now,
        }
    }

    /// Title derived from the Markdown body alone, ignoring any override.
    pub fn title(&self) -> Option<String> {
        crate::markdown::derive_title(&self.body)
    }

    /// Title shown in lists and window captions: the non-blank override
    /// (trimmed), else the title derived from the body, else `fallback`
    /// (typically the localized "Untitled").
    pub fn display_title(&self, fallback: &str) -> String {
        self.title_override
            .as_deref()
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .map(str::to_owned)
            .or_else(|| self.title())
            .unwrap_or_else(|| fallback.to_owned())
    }

    /// See [`crate::markdown::word_count`].
    pub fn word_count(&self) -> usize {
        crate::markdown::word_count(&self.body)
    }

    /// See [`crate::markdown::excerpt`].
    pub fn excerpt(&self, max_chars: usize) -> String {
        crate::markdown::excerpt(&self.body, max_chars)
    }

    /// See [`crate::markdown::task_progress`].
    pub fn task_progress(&self) -> crate::markdown::TaskProgress {
        crate::markdown::task_progress(&self.body)
    }

    /// See [`crate::search::extract_tags`].
    pub fn tags(&self) -> Vec<String> {
        crate::search::extract_tags(&self.body)
    }

    /// The geometry to store for this note's tile while its window has the
    /// bounds `window`. A shaded tile's window is only its header bar, so
    /// the stored height, the one rolling the tile down restores, is kept;
    /// position and width always follow the window.
    pub fn geometry_from_window(&self, window: NoteGeometry) -> NoteGeometry {
        if self.shaded {
            NoteGeometry {
                height: self.geometry.height,
                ..window
            }
        } else {
            window
        }
    }

    /// Whether nobody wrote anything in the note: no text and no title.
    pub fn is_blank(&self) -> bool {
        self.body.trim().is_empty() && self.title_override.is_none()
    }

    pub fn is_uncategorized(&self) -> bool {
        self.category.is_empty()
    }

    /// Category filter used by search and sidebar listings: `None` matches
    /// every note, `Some("")` only uncategorized notes, and `Some(name)` notes
    /// in exactly that category.
    pub fn in_category(&self, category: Option<&str>) -> bool {
        category.is_none_or(|category| self.category == category)
    }

    /// Structured and full-text search; see [`crate::search::SearchQuery`].
    ///
    /// Plain terms match case-insensitively across the display title, body and
    /// category in any order, and a blank query matches every note.
    pub fn matches_query(&self, query: &str) -> bool {
        crate::search::SearchQuery::parse(query).matches(self)
    }

    /// Replaces the body and bumps `updated_at`.
    pub fn set_body(&mut self, body: impl Into<String>) {
        self.body = body.into();
        self.touch();
    }

    /// Marks the content as edited now. The timestamp always moves forward,
    /// even if the clock was set back since the last edit: optimistic
    /// concurrency checks compare it and would miss the edit otherwise.
    pub fn touch(&mut self) {
        self.updated_at = Utc::now().max(self.updated_at + MIN_EDIT_STEP);
    }
}

/// Sidebar order: pinned notes first, then most recently updated, with the
/// id as a deterministic tie-breaker (newest first, like `updated_at`).
pub fn display_order(a: &Note, b: &Note) -> Ordering {
    b.pinned
        .cmp(&a.pinned)
        .then_with(|| b.updated_at.cmp(&a.updated_at))
        .then_with(|| b.id.cmp(&a.id))
}

/// Filters `notes` with [`Note::in_category`] and [`Note::matches_query`] and
/// sorts the result by [`display_order`].
///
/// Pure and allocation-light, so the UI can run it on its in-memory note list
/// on every keystroke instead of going back to disk.
pub fn search_notes(
    notes: impl IntoIterator<Item = Note>,
    query: &str,
    category: Option<&str>,
) -> Vec<Note> {
    let parsed = crate::search::SearchQuery::parse(query);
    let mut found: Vec<Note> = notes
        .into_iter()
        .filter(|note| note.in_category(category) && parsed.matches(note))
        .collect();
    found.sort_by(display_order);
    found
}

#[cfg(test)]
mod tests {
    use chrono::Duration;

    use super::*;

    #[test]
    fn note_id_round_trips_through_string() {
        let id = NoteId::new();
        let parsed: NoteId = id.to_string().parse().expect("valid uuid");
        assert_eq!(id, parsed);
        assert!("not-a-uuid".parse::<NoteId>().is_err());
    }

    fn id(text: &str) -> NoteId {
        text.parse().expect("valid uuid")
    }

    #[test]
    fn resolve_note_id_accepts_full_ids_in_any_form() {
        let a = id("0193a4b2-c3d4-7e5f-8a6b-1c2d3e4f5a6b");
        let ids = [a, id("0193a4b2-c3d4-7e5f-8a6b-000000000000")];
        for query in [
            "0193a4b2-c3d4-7e5f-8a6b-1c2d3e4f5a6b",
            " 0193A4B2-C3D4-7E5F-8A6B-1C2D3E4F5A6B\n",
            "0193a4b2c3d47e5f8a6b1c2d3e4f5a6b",
            "{0193a4b2-c3d4-7e5f-8a6b-1c2d3e4f5a6b}",
            "urn:uuid:0193a4b2-c3d4-7e5f-8a6b-1c2d3e4f5a6b",
        ] {
            assert_eq!(resolve_note_id(query, ids), Ok(a), "{query:?}");
        }
        let unknown = "0193a4b2-c3d4-7e5f-8a6b-ffffffffffff";
        assert_eq!(
            resolve_note_id(unknown, ids),
            Err(NoteIdLookupError::NotFound(unknown.to_owned()))
        );
    }

    #[test]
    fn resolve_note_id_matches_unique_prefixes() {
        let a = id("0193a4b2-c3d4-7e5f-8a6b-1c2d3e4f5a6b");
        let b = id("0193a4b2-c3d5-7000-8000-000000000000");
        let c = id("0193ffff-0000-7000-8000-000000000000");
        let ids = [a, b, c];
        assert_eq!(resolve_note_id("0193ff", ids), Ok(c));
        assert_eq!(resolve_note_id("0193A4B2C3D4", ids), Ok(a), "hyphen-free");
        assert_eq!(resolve_note_id("0193a4b2-c3d5", ids), Ok(b), "hyphenated");
        assert_eq!(
            resolve_note_id("0193a4b2c3d", ids),
            Err(NoteIdLookupError::Ambiguous {
                query: "0193a4b2c3d".to_owned(),
                candidates: vec![a, b],
            })
        );
        assert_eq!(
            resolve_note_id("0193", ids),
            Err(NoteIdLookupError::Ambiguous {
                query: "0193".to_owned(),
                candidates: vec![a, b, c],
            })
        );
        assert_eq!(
            resolve_note_id("abcd", ids),
            Err(NoteIdLookupError::NotFound("abcd".to_owned()))
        );
        // A hyphen where the canonical form has none matches nothing.
        assert!(matches!(
            resolve_note_id("0193-a4b2", ids),
            Err(NoteIdLookupError::NotFound(_))
        ));
        // Listing an id twice does not make it ambiguous.
        assert_eq!(resolve_note_id("0193ff", [c, c]), Ok(c));
    }

    #[test]
    fn resolve_note_id_rejects_malformed_queries() {
        let ids = [NoteId::new()];
        for bad in [
            "",
            "   ",
            "019",
            "01-9",
            "xyz12345",
            "0193a4b2 c3",
            "../0193",
        ] {
            assert_eq!(
                resolve_note_id(bad, ids),
                Err(NoteIdLookupError::Invalid(bad.trim().to_owned())),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn unique_prefixes_tell_every_id_apart() {
        let a = id("0193a4b2-c3d4-7e5f-8a6b-1c2d3e4f5a6b");
        let b = id("0193a4b2-c3d5-7000-8000-000000000000");
        let c = id("0193ffff-0000-7000-8000-000000000000");
        assert_eq!(unique_prefix_len(&[a, b, c], 0), 12);
        assert_eq!(unique_prefix_len(&[a, c], 0), NOTE_ID_PREFIX_MIN_LEN + 1);
        assert_eq!(unique_prefix_len(&[a, c], 8), 8, "never below the minimum");
        assert_eq!(unique_prefix_len(&[], 8), 8);
        assert_eq!(unique_prefix_len(&[a, a], 0), NOTE_ID_PREFIX_MIN_LEN);
        assert_eq!(unique_prefix_len(&[a], 99), 32, "never above 32");
        let len = unique_prefix_len(&[a, b, c], 0);
        for id in [a, b, c] {
            assert_eq!(resolve_note_id(&id.short(len), [a, b, c]), Ok(id));
        }
        assert_eq!(a.short(8), "0193a4b2");
        assert_eq!(a.short(99), "0193a4b2c3d47e5f8a6b1c2d3e4f5a6b");
    }

    #[test]
    fn note_ids_sort_by_creation() {
        let first = NoteId::new();
        let second = NoteId::new();
        assert!(first < second);
    }

    #[test]
    fn note_serializes_with_defaults_for_optional_fields() {
        let note = Note::new("# Hello");
        let json = serde_json::to_value(&note).expect("serialize");
        assert_eq!(json["kind"], "sticky");
        assert_eq!(json["color"], "yellow");
        assert_eq!(json["shaded"], false);

        let mut minimal = json;
        let obj = minimal.as_object_mut().expect("object");
        for key in [
            "kind",
            "color",
            "geometry",
            "always_on_top",
            "category",
            "pinned",
            "tile_open",
            "shaded",
            "title_override",
        ] {
            obj.remove(key);
        }
        let back: Note = serde_json::from_value(minimal).expect("deserialize");
        assert_eq!(back, note);
        assert!(
            !back.shaded,
            "notes saved before roll-up existed are unshaded"
        );
    }

    #[test]
    fn new_fields_round_trip() {
        let mut note = Note::new("body");
        note.category = "Work".into();
        note.pinned = true;
        note.tile_open = true;
        note.shaded = true;
        note.title_override = Some("Custom".into());
        let json = serde_json::to_string(&note).expect("serialize");
        let back: Note = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, note);
    }

    #[test]
    fn shaded_tiles_keep_their_unshaded_height() {
        let mut note = Note::new("x");
        note.geometry = NoteGeometry {
            x: 10.0,
            y: 20.0,
            width: 300.0,
            height: 240.0,
        };
        let header_bar = NoteGeometry {
            x: 50.0,
            y: -60.0,
            width: 320.0,
            height: 36.0,
        };
        assert_eq!(
            note.geometry_from_window(header_bar),
            header_bar,
            "an unshaded tile stores its window as it is"
        );

        note.shaded = true;
        assert_eq!(
            note.geometry_from_window(header_bar),
            NoteGeometry {
                x: 50.0,
                y: -60.0,
                width: 320.0,
                height: 240.0,
            },
            "moving or widening a shaded tile keeps the height it rolls down to"
        );
    }

    #[test]
    fn task_progress_delegates_to_markdown() {
        let note = Note::new("- [x] done\n- [ ] open\n- [X] also done\n");
        assert_eq!(
            note.task_progress(),
            crate::markdown::TaskProgress { done: 2, total: 3 }
        );
        assert_eq!(Note::new("no tasks").task_progress().total, 0);
    }

    #[test]
    fn palette_lists_every_color_once() {
        assert_eq!(NoteColor::ALL[0], NoteColor::default());
        for (i, a) in NoteColor::ALL.iter().enumerate() {
            assert!(!NoteColor::ALL[i + 1..].contains(a), "{a:?} repeated");
        }
        let json = serde_json::to_string(&NoteColor::ALL).expect("serialize");
        assert_eq!(json, r#"["yellow","green","blue","pink","purple","gray"]"#);
    }

    #[test]
    fn view_mode_defaults_to_split_and_uses_snake_case() {
        assert_eq!(ViewMode::default(), ViewMode::Split);
        assert_eq!(
            serde_json::to_string(&ViewMode::Preview).expect("serialize"),
            r#""preview""#
        );
        let parsed: ViewMode = serde_json::from_str(r#""edit""#).expect("parse");
        assert_eq!(parsed, ViewMode::Edit);
        assert_eq!(ViewMode::ALL.len(), 3);
    }

    #[test]
    fn geometry_sanitizes_unrepresentable_values() {
        let broken = NoteGeometry {
            x: f32::NAN,
            y: -40.0,
            width: f32::INFINITY,
            height: 0.0,
        };
        let fixed = broken.sanitized();
        let defaults = NoteGeometry::default();
        assert_eq!(fixed.x, defaults.x);
        assert_eq!(
            fixed.y, -40.0,
            "negative coordinates are legal on multi-monitor setups"
        );
        assert_eq!(fixed.width, defaults.width);
        assert_eq!(fixed.height, defaults.height);

        let fine = NoteGeometry {
            x: 1.0,
            y: 2.0,
            width: 3.0,
            height: 4.0,
        };
        assert_eq!(fine.sanitized(), fine);
    }

    #[test]
    fn category_name_accepts_and_trims_valid_names() {
        assert_eq!(
            CategoryName::new("  Work ").expect("valid").as_str(),
            "Work"
        );
        assert_eq!(
            CategoryName::new("工作 筆記").expect("valid").as_str(),
            "工作 筆記"
        );
        assert_eq!(CategoryName::new("v1.2").expect("valid").as_str(), "v1.2");
        let max = "字".repeat(CategoryName::MAX_CHARS);
        assert!(
            CategoryName::new(&max).is_ok(),
            "limit counts chars, not bytes"
        );
    }

    #[test]
    fn category_name_rejects_invalid_names() {
        let too_long = "a".repeat(CategoryName::MAX_CHARS + 1);
        for bad in [
            "",
            "   ",
            "\t\n",
            "a/b",
            "a\\b",
            "..",
            "a..b",
            "line\nbreak",
            "nul\0",
            "bell\u{7}",
            too_long.as_str(),
        ] {
            assert!(
                matches!(CategoryName::new(bad), Err(CoreError::InvalidCategory(raw)) if raw == bad),
                "{bad:?} should be rejected"
            );
        }
    }

    #[test]
    fn category_name_serde_validates() {
        let name: CategoryName = serde_json::from_str(r#""Ideas""#).expect("valid");
        assert_eq!(name.to_string(), "Ideas");
        assert_eq!(
            serde_json::to_string(&name).expect("serialize"),
            r#""Ideas""#
        );
        assert!(serde_json::from_str::<CategoryName>(r#""a/b""#).is_err());
        assert_eq!(
            "x".parse::<CategoryName>().expect("parse").into_string(),
            "x"
        );
        assert_eq!(String::from(CategoryName::new("y").expect("valid")), "y");
    }

    #[test]
    fn display_title_prefers_non_blank_override() {
        let mut note = Note::new("# Derived\n\nbody");
        assert_eq!(note.display_title("Untitled"), "Derived");

        note.title_override = Some("  Custom  ".into());
        assert_eq!(note.display_title("Untitled"), "Custom");

        note.title_override = Some(" \t ".into());
        assert_eq!(note.display_title("Untitled"), "Derived");

        note.body = "   ".into();
        assert_eq!(note.display_title("Untitled"), "Untitled");
        assert_eq!(note.title(), None);
    }

    #[test]
    fn word_count_and_excerpt_delegate_to_markdown() {
        let note = Note::new("# Hello world\n\n你好");
        assert_eq!(note.word_count(), 4);
        assert_eq!(note.excerpt(100), "Hello world 你好");
        assert_eq!(note.excerpt(5), "Hello…");
    }

    #[test]
    fn category_filter() {
        let mut note = Note::new("x");
        assert!(note.is_uncategorized());
        assert!(note.in_category(None));
        assert!(note.in_category(Some("")));
        assert!(!note.in_category(Some("Work")));

        note.category = "Work".into();
        assert!(!note.is_uncategorized());
        assert!(note.in_category(Some("Work")));
        assert!(
            !note.in_category(Some("work")),
            "categories are case-sensitive"
        );
        assert!(!note.in_category(Some("")));
    }

    #[test]
    fn query_matching_is_case_insensitive_and_order_independent() {
        let mut note = Note::new("# Groceries\n\nBuy MILK and eggs");
        note.category = "Home".into();
        note.title_override = Some("Weekend Shopping".into());

        assert!(note.matches_query(""));
        assert!(note.matches_query("   "));
        assert!(note.matches_query("milk"));
        assert!(note.matches_query("EGGS milk"));
        assert!(note.matches_query("shopping"), "matches the override title");
        assert!(note.matches_query("home"), "matches the category");
        assert!(note.matches_query("groceries"));
        assert!(!note.matches_query("bread"));
        assert!(!note.matches_query("milk bread"), "every term must match");
    }

    #[test]
    fn query_matches_markup_free_title_and_cjk() {
        let note = Note::new("# Gro**ceries**\n\n買牛奶");
        assert!(note.matches_query("groceries"), "title has markup stripped");
        assert!(note.matches_query("牛奶"));
    }

    #[test]
    fn query_terms_do_not_span_field_boundaries() {
        let mut note = Note::new("tail");
        note.title_override = Some("head".into());
        assert!(!note.matches_query("headtail"));
    }

    fn note_at(body: &str, minutes: i64, pinned: bool) -> Note {
        let mut note = Note::new(body);
        note.updated_at = DateTime::<Utc>::UNIX_EPOCH + Duration::minutes(minutes);
        note.pinned = pinned;
        note
    }

    #[test]
    fn display_order_puts_pinned_then_recent_first() {
        let old_pinned = note_at("old pinned", 1, true);
        let new_plain = note_at("new plain", 10, false);
        let old_plain = note_at("old plain", 2, false);
        let tie_a = note_at("tie a", 5, false);
        let tie_b = note_at("tie b", 5, false); // created later => larger id

        let sorted = search_notes(
            vec![
                old_plain.clone(),
                tie_a.clone(),
                new_plain.clone(),
                tie_b.clone(),
                old_pinned.clone(),
            ],
            "",
            None,
        );
        let ids: Vec<NoteId> = sorted.iter().map(|n| n.id).collect();
        assert_eq!(
            ids,
            vec![
                old_pinned.id,
                new_plain.id,
                tie_b.id,
                tie_a.id,
                old_plain.id
            ]
        );
    }

    #[test]
    fn search_notes_filters_by_category_and_query() {
        let mut work = Note::new("quarterly report");
        work.category = "Work".into();
        let home = Note::new("quarterly taxes");

        let all = search_notes(vec![work.clone(), home.clone()], "quarterly", None);
        assert_eq!(all.len(), 2);

        let only_work = search_notes(vec![work.clone(), home.clone()], "quarterly", Some("Work"));
        assert_eq!(only_work, vec![work.clone()]);

        let uncategorized = search_notes(vec![work.clone(), home.clone()], "", Some(""));
        assert_eq!(uncategorized, vec![home]);

        assert!(search_notes(vec![work], "taxes", Some("Work")).is_empty());
    }
}
