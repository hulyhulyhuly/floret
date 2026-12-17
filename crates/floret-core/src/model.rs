//! Domain model for notes and desktop tiles.

use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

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

/// Window geometry in logical pixels, persisted so notes reopen in place.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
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

/// A Markdown note.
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
            created_at: now,
            updated_at: now,
        }
    }

    /// Display title derived from the Markdown body.
    pub fn title(&self) -> Option<String> {
        crate::markdown::derive_title(&self.body)
    }

    /// Replaces the body and bumps `updated_at`.
    pub fn set_body(&mut self, body: impl Into<String>) {
        self.body = body.into();
        self.touch();
    }

    pub fn touch(&mut self) {
        self.updated_at = Utc::now();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_id_round_trips_through_string() {
        let id = NoteId::new();
        let parsed: NoteId = id.to_string().parse().expect("valid uuid");
        assert_eq!(id, parsed);
    }

    #[test]
    fn note_serializes_with_defaults_for_optional_fields() {
        let note = Note::new("# Hello");
        let json = serde_json::to_value(&note).expect("serialize");
        assert_eq!(json["kind"], "sticky");
        assert_eq!(json["color"], "yellow");

        let mut minimal = json;
        let obj = minimal.as_object_mut().expect("object");
        for key in ["kind", "color", "geometry", "always_on_top"] {
            obj.remove(key);
        }
        let back: Note = serde_json::from_value(minimal).expect("deserialize");
        assert_eq!(back, note);
    }
}
