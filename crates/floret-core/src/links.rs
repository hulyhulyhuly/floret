//! Links between notes: "this idea led to that plan".
//!
//! There are two ways to make one. The user links a note to another, which is stored
//! with the first one, as [`Note::links`], and names the other by its id, so neither a
//! new title nor an edit breaks it. Or they write it into the text, by title or by id;
//! see [`LinkTarget`]. What leads *to* a note is not stored anywhere: [`LinkGraph`]
//! works it out from all notes, which callers have in memory anyway.
//!
//! The note at the other end may be gone, because deleting a note changes no other
//! one. Whatever shows links leaves such a link out. It stays stored, as the note may
//! come back from the trash, until the user changes the links of the note it starts at
//! ([`Note::forget_links`]).

mod graph;
mod text;

use serde::{Deserialize, Deserializer, Serialize};

pub use graph::{FoundNote, LinkDirection, LinkGraph, LinkOrigin, LinkedNote};
pub(crate) use text::without_brackets;
pub use text::{LinkTarget, markdown_link, with_plain_links};

use crate::error::{CoreError, Result};
use crate::model::{Note, NoteId};

/// Most links that can start at one note. Far more than anybody follows; keeps a
/// runaway script from filling the sidecar.
pub const MAX_LINKS: usize = 64;
/// Longest label in characters: a word or two next to a title.
pub const MAX_LABEL_CHARS: usize = 32;

/// A link that the user made from the note it is stored with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteLink {
    pub target: NoteId,
    /// What the link means to the user, such as "next".
    #[serde(default)]
    pub label: Option<String>,
}

impl Note {
    /// Links this note to `target`. If it is linked already, only the label can
    /// change: `None` leaves it as it is, and a blank one removes it.
    ///
    /// Returns whether that changed anything.
    pub fn link_to(&mut self, target: NoteId, label: Option<&str>) -> Result<bool> {
        if target == self.id {
            return Err(CoreError::InvalidLink("a note cannot be linked to itself"));
        }
        let label = label.map(checked_label).transpose()?;
        if let Some(link) = self.links.iter_mut().find(|link| link.target == target) {
            let Some(label) = label.filter(|label| *label != link.label) else {
                return Ok(false);
            };
            link.label = label;
            return Ok(true);
        }
        if self.links.len() >= MAX_LINKS {
            return Err(CoreError::InvalidLink(
                "the note has too many links already",
            ));
        }
        self.links.push(NoteLink {
            target,
            label: label.flatten(),
        });
        Ok(true)
    }

    /// Takes the link to `target` back. Returns whether there was one.
    pub fn unlink_from(&mut self, target: NoteId) -> bool {
        let before = self.links.len();
        self.links.retain(|link| link.target != target);
        self.links.len() != before
    }

    pub fn is_linked_to(&self, target: NoteId) -> bool {
        self.links.iter().any(|link| link.target == target)
    }

    /// Drops the links to notes that `is_gone` says do not exist. Nobody sees these, so
    /// they could not be taken back, but they count towards [`MAX_LINKS`].
    ///
    /// Belongs before a change to the links, and nowhere else: a note can come back.
    pub fn forget_links(&mut self, is_gone: impl Fn(NoteId) -> bool) {
        self.links.retain(|link| !is_gone(link.target));
    }
}

/// The trimmed label, or `None` for a blank one.
fn checked_label(label: &str) -> Result<Option<String>> {
    let label = label.trim();
    if label.chars().count() > MAX_LABEL_CHARS || label.chars().any(char::is_control) {
        return Err(CoreError::InvalidLink(
            "the label must be a single line of at most 32 characters",
        ));
    }
    Ok((!label.is_empty()).then(|| label.to_owned()))
}

/// Reads links one by one, so that one that makes no sense, written by hand or by a
/// newer version, does not cost the note the others.
pub(crate) fn deserialize_leniently<'de, D>(deserializer: D) -> Result<Vec<NoteLink>, D::Error>
where
    D: Deserializer<'de>,
{
    let links = Vec::<serde_json::Value>::deserialize(deserializer)?;
    Ok(links
        .into_iter()
        .filter_map(|link| {
            serde_json::from_value(link)
                .inspect_err(|error| tracing::warn!(%error, "ignoring an invalid link"))
                .ok()
        })
        .collect())
}

/// `links` of the note `id` as they were stored, without what [`Note::link_to`]
/// would have refused.
pub(crate) fn sanitized(links: Vec<NoteLink>, id: NoteId) -> Vec<NoteLink> {
    let mut kept: Vec<NoteLink> = Vec::with_capacity(links.len().min(MAX_LINKS));
    for link in links {
        let is_new = link.target != id && kept.iter().all(|other| other.target != link.target);
        if is_new && kept.len() < MAX_LINKS {
            kept.push(NoteLink {
                target: link.target,
                label: link
                    .label
                    .and_then(|label| checked_label(&label).ok())
                    .flatten(),
            });
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notes(count: usize) -> Vec<Note> {
        (0..count).map(|n| Note::new(format!("Note {n}"))).collect()
    }

    #[test]
    fn linking_again_changes_only_the_label() {
        let mut notes = notes(2);
        let target = notes[1].id;
        let note = &mut notes[0];
        assert!(note.link_to(target, None).expect("linked"));
        assert!(!note.link_to(target, None).expect("already linked"));
        assert!(note.link_to(target, Some(" next ")).expect("labelled"));
        assert!(!note.link_to(target, None).expect("the label stays"));
        assert_eq!(note.links[0].label.as_deref(), Some("next"));
        assert!(note.link_to(target, Some(" ")).expect("label removed"));
        assert_eq!(
            note.links,
            [NoteLink {
                target,
                label: None
            }]
        );

        assert!(note.unlink_from(target));
        assert!(!note.unlink_from(target));
        assert!(note.links.is_empty());
    }

    #[test]
    fn senseless_links_are_refused() {
        let mut note = Note::new("");
        let itself = note.id;
        assert!(note.link_to(itself, None).is_err());
        for label in ["a\nb".to_owned(), "x".repeat(MAX_LABEL_CHARS + 1)] {
            assert!(note.link_to(NoteId::new(), Some(&label)).is_err());
        }
        assert!(note.links.is_empty());

        let longest = "字".repeat(MAX_LABEL_CHARS);
        note.link_to(NoteId::new(), Some(&longest)).expect("fits");
        for _ in 1..MAX_LINKS {
            note.link_to(NoteId::new(), None).expect("room left");
        }
        assert!(note.link_to(NoteId::new(), None).is_err());
        let known = note.links[0].target;
        assert!(note.link_to(known, Some("still")).expect("no new link"));
    }

    #[test]
    fn links_to_deleted_notes_make_room_for_others() {
        let mut note = Note::new("");
        for _ in 0..MAX_LINKS {
            note.link_to(NoteId::new(), None).expect("room left");
        }
        let kept = note.links[3].target;
        assert!(note.link_to(NoteId::new(), None).is_err());
        note.forget_links(|id| id != kept);
        assert_eq!(note.links.len(), 1);
        assert!(note.link_to(NoteId::new(), None).expect("room again"));
        assert!(note.is_linked_to(kept));
    }

    #[test]
    fn stored_links_that_make_no_sense_are_dropped() {
        let (id, target) = (NoteId::new(), NoteId::new());
        let link = |target, label: Option<&str>| NoteLink {
            target,
            label: label.map(str::to_owned),
        };
        let stored = vec![
            link(id, None),
            link(target, Some(" a\tb ")),
            link(target, Some("again")),
        ];
        assert_eq!(sanitized(stored, id), [link(target, None)]);

        let many = (0..100).map(|_| link(NoteId::new(), None)).collect();
        assert_eq!(sanitized(many, id).len(), MAX_LINKS);
    }
}
