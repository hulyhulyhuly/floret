//! Links between notes: "this idea led to that plan".
//!
//! A link starts at one note, which it is stored with, and names the other one by
//! its id, so neither a new title nor an edit breaks it. What leads *to* a note is
//! not stored anywhere: it is looked up among all notes, which callers have in
//! memory anyway.
//!
//! The note at the other end may be gone, because deleting a note changes no other
//! one. Such a link stays where it is, as the note may come back from the trash,
//! but whatever shows links leaves it out.

use serde::{Deserialize, Deserializer, Serialize};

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

/// Which way a link goes, as seen from the note one is looking at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkDirection {
    /// To the other note.
    Outgoing,
    /// From the other note.
    Incoming,
    /// Each note links to the other one.
    Both,
}

/// A note at the other end of a link.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LinkedNote<'a> {
    pub note: &'a Note,
    pub direction: LinkDirection,
    /// The label of the outgoing link, else that of the incoming one.
    pub label: Option<&'a str>,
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
}

/// The notes that are linked with `id`, each of them once: first those it links to,
/// in the order the links were made, then those that only link to it, in the order
/// of `notes`.
pub fn linked_notes(notes: &[Note], id: NoteId) -> Vec<LinkedNote<'_>> {
    let Some(this) = notes.iter().find(|note| note.id == id) else {
        return Vec::new();
    };
    let mut linked: Vec<LinkedNote<'_>> = this
        .links
        .iter()
        .filter(|link| link.target != id)
        .filter_map(|link| {
            let note = notes.iter().find(|note| note.id == link.target)?;
            let back = link_between(note, id);
            Some(LinkedNote {
                note,
                direction: match back {
                    Some(_) => LinkDirection::Both,
                    None => LinkDirection::Outgoing,
                },
                label: link
                    .label
                    .as_deref()
                    .or_else(|| back.and_then(|link| link.label.as_deref())),
            })
        })
        .collect();
    linked.extend(
        notes
            .iter()
            .filter(|note| note.id != id && !this.is_linked_to(note.id))
            .filter_map(|note| {
                let link = link_between(note, id)?;
                Some(LinkedNote {
                    note,
                    direction: LinkDirection::Incoming,
                    label: link.label.as_deref(),
                })
            }),
    );
    linked
}

fn link_between(from: &Note, to: NoteId) -> Option<&NoteLink> {
    from.links.iter().find(|link| link.target == to)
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

    /// Who is linked with note `id`, as positions in `notes`.
    fn seen_from(notes: &[Note], id: usize) -> Vec<(usize, LinkDirection, Option<&str>)> {
        let position = |id: NoteId| notes.iter().position(|note| note.id == id);
        linked_notes(notes, notes[id].id)
            .into_iter()
            .map(|linked| {
                let position = position(linked.note.id).expect("one of the notes");
                (position, linked.direction, linked.label)
            })
            .collect()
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
    fn links_are_seen_from_both_ends() {
        use LinkDirection::{Both, Incoming, Outgoing};

        let mut notes = notes(4);
        let ids: Vec<NoteId> = notes.iter().map(|note| note.id).collect();
        notes[0].link_to(ids[2], Some("plan")).expect("linked");
        notes[0].link_to(ids[1], None).expect("linked");
        notes[1].link_to(ids[0], Some("idea")).expect("linked");
        notes[3].link_to(ids[0], None).expect("linked");

        assert_eq!(
            seen_from(&notes, 0),
            [
                (2, Outgoing, Some("plan")),
                (1, Both, Some("idea")),
                (3, Incoming, None),
            ]
        );
        assert_eq!(seen_from(&notes, 1), [(0, Both, Some("idea"))]);
        assert_eq!(seen_from(&notes, 2), [(0, Incoming, Some("plan"))]);
        assert_eq!(seen_from(&notes, 3), [(0, Outgoing, None)]);
        assert!(linked_notes(&notes, NoteId::new()).is_empty());
    }

    #[test]
    fn a_deleted_note_is_left_out_but_not_forgotten() {
        let mut notes = notes(2);
        let deleted = NoteId::new();
        notes[0].link_to(deleted, None).expect("linked");
        assert!(seen_from(&notes, 0).is_empty());
        assert!(notes[0].is_linked_to(deleted), "it may come back");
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
