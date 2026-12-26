//! Which notes are linked, seen from both ends.

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use serde::Serialize;

use super::text::{LinkTarget, targets};
use crate::markdown::{TITLE_MAX_CHARS, truncate_chars};
use crate::model::{Note, NoteId, NoteIdLookupError, resolve_note_id};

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

/// Where a link between two notes is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkOrigin {
    /// Next to the text of a note ([`Note::links`]), where it can be taken back.
    Stored,
    /// Only in the text itself.
    Text,
}

/// A note at the other end of a link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedNote {
    pub id: NoteId,
    pub direction: LinkDirection,
    /// Stored if at least one of the links between the two notes is.
    pub origin: LinkOrigin,
    /// The label of the outgoing link, else that of the incoming one.
    pub label: Option<String>,
}

/// What [`LinkGraph::find`] has found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FoundNote {
    One(NoteId),
    /// More than one fits, so none is meant for sure.
    Several,
    Nothing,
}

/// The links between all notes of a library.
///
/// A link to a note that is gone is left out. It stays where it is kept, as the note
/// may come back from the trash.
#[derive(Debug, Default)]
pub struct LinkGraph {
    known: HashMap<NoteId, KnownNote>,
    /// Worked out when a title is looked up. Most libraries never need it.
    titles: OnceCell<HashMap<String, Vec<NoteId>>>,
    linked: HashMap<NoteId, Vec<LinkedNote>>,
    version: u64,
}

/// What a note says that matters here, as long as it is not changed.
#[derive(Debug)]
struct KnownNote {
    updated_at: DateTime<Utc>,
    title_override: Option<String>,
    category: String,
    targets: Vec<LinkTarget>,
    /// As [`comparable`] makes it; worked out on demand.
    title: OnceCell<String>,
}

impl KnownNote {
    fn new(note: &Note) -> Self {
        Self {
            updated_at: note.updated_at,
            title_override: note.title_override.clone(),
            category: note.category.clone(),
            targets: targets(&note.body),
            title: OnceCell::new(),
        }
    }

    fn is_current(&self, note: &Note) -> bool {
        self.updated_at == note.updated_at
            && self.title_override == note.title_override
            && self.category == note.category
    }
}

impl LinkGraph {
    /// The links between `notes`, which are all there are.
    pub fn of(notes: &[Note]) -> Self {
        let mut graph = Self::default();
        graph.update(notes);
        graph
    }

    /// Follows changes of `notes`, which are all there are. Only the texts that are new
    /// are read again.
    pub fn update(&mut self, notes: &[Note]) {
        let ids: HashSet<NoteId> = notes.iter().map(|note| note.id).collect();
        let before = self.known.len();
        self.known.retain(|id, _| ids.contains(id));
        let mut is_changed = self.known.len() != before;
        for note in notes {
            let is_current = self
                .known
                .get(&note.id)
                .is_some_and(|known| known.is_current(note));
            if !is_current {
                self.known.insert(note.id, KnownNote::new(note));
                is_changed = true;
            }
        }
        if is_changed {
            self.titles.take();
            self.version += 1;
        }
        self.connect(notes);
    }

    /// Changes whenever [`Self::find`] may answer something else than before.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// The notes that are linked with `id`, each of them once: first those it links to,
    /// in the order the links were made and then in that of the text, then those that
    /// only link to it, in the order of the notes.
    pub fn linked_with(&self, id: NoteId) -> &[LinkedNote] {
        self.linked.get(&id).map_or(&[], Vec::as_slice)
    }

    /// The note among `notes`, the ones of the last [`Self::update`], that a link in the
    /// text of `source` leads to.
    ///
    /// Several notes can have the same title. Then it is the one in the same category as
    /// `source`, if there is only one.
    pub fn find(&self, target: &LinkTarget, source: NoteId, notes: &[Note]) -> FoundNote {
        match target {
            LinkTarget::Id(query) => {
                match resolve_note_id(query, notes.iter().map(|note| note.id)) {
                    Ok(id) => FoundNote::One(id),
                    Err(NoteIdLookupError::Ambiguous { .. }) => FoundNote::Several,
                    Err(NoteIdLookupError::Invalid(_) | NoteIdLookupError::NotFound(_)) => {
                        FoundNote::Nothing
                    }
                }
            }
            LinkTarget::Title(title) => self.find_title(title, source, notes),
        }
    }

    /// Whether the text of `source` links to `target`, which only an edit can change.
    /// `notes` are the ones of the last [`Self::update`].
    pub fn is_in_text(&self, source: NoteId, target: NoteId, notes: &[Note]) -> bool {
        self.known.get(&source).is_some_and(|known| {
            let mut targets = known.targets.iter();
            targets.any(|link| self.find(link, source, notes) == FoundNote::One(target))
        })
    }

    fn find_title(&self, title: &str, source: NoteId, notes: &[Note]) -> FoundNote {
        let titles = self.titles.get_or_init(|| self.index_titles(notes));
        let with_title = |title: &str| -> Vec<NoteId> {
            let ids = titles.get(&comparable(title)).into_iter().flatten();
            ids.copied().filter(|id| *id != source).collect()
        };
        let mut found = with_title(title);
        if found.is_empty() {
            // Titles that come from the text are cut off.
            found = with_title(&truncate_chars(title, TITLE_MAX_CHARS));
        }
        if found.len() > 1 {
            let category = |id| self.known.get(id).map(|known| &known.category);
            let mut nearby = found
                .iter()
                .filter(|id| category(id) == category(&source))
                .copied();
            return match (nearby.next(), nearby.next()) {
                (Some(id), None) => FoundNote::One(id),
                _ => FoundNote::Several,
            };
        }
        found
            .first()
            .map_or(FoundNote::Nothing, |id| FoundNote::One(*id))
    }

    fn index_titles(&self, notes: &[Note]) -> HashMap<String, Vec<NoteId>> {
        let mut titles: HashMap<String, Vec<NoteId>> = HashMap::with_capacity(notes.len());
        for note in notes {
            let Some(known) = self.known.get(&note.id) else {
                continue;
            };
            let title = known
                .title
                .get_or_init(|| comparable(&note.display_title("")));
            if !title.is_empty() {
                titles.entry(title.clone()).or_default().push(note.id);
            }
        }
        titles
    }

    /// Works out `linked`.
    fn connect(&mut self, notes: &[Note]) {
        let mut outgoing: HashMap<NoteId, Vec<Outgoing<'_>>> = HashMap::new();
        for note in notes {
            let links = self.links_from(note, notes);
            if !links.is_empty() {
                outgoing.insert(note.id, links);
            }
        }

        let link_between = |from: NoteId, to: NoteId| {
            let links = outgoing.get(&from)?;
            links.iter().find(|link| link.target == to)
        };
        let mut linked: HashMap<NoteId, Vec<LinkedNote>> = HashMap::new();
        for note in notes {
            for link in outgoing.get(&note.id).into_iter().flatten() {
                let back = link_between(link.target, note.id);
                let is_stored = [Some(link), back]
                    .into_iter()
                    .flatten()
                    .any(|link| link.origin == LinkOrigin::Stored);
                linked.entry(note.id).or_default().push(LinkedNote {
                    id: link.target,
                    direction: match back {
                        Some(_) => LinkDirection::Both,
                        None => LinkDirection::Outgoing,
                    },
                    origin: match is_stored {
                        true => LinkOrigin::Stored,
                        false => LinkOrigin::Text,
                    },
                    label: link
                        .label
                        .or_else(|| back.and_then(|link| link.label))
                        .map(str::to_owned),
                });
            }
        }
        // After all of the others.
        for note in notes {
            for link in outgoing.get(&note.id).into_iter().flatten() {
                if link_between(link.target, note.id).is_none() {
                    linked.entry(link.target).or_default().push(LinkedNote {
                        id: note.id,
                        direction: LinkDirection::Incoming,
                        origin: link.origin,
                        label: link.label.map(str::to_owned),
                    });
                }
            }
        }
        self.linked = linked;
    }

    /// The links that start at `note` and lead to another one that exists, one for each.
    fn links_from<'a>(&self, note: &'a Note, notes: &[Note]) -> Vec<Outgoing<'a>> {
        let stored = note.links.iter().map(|link| Outgoing {
            target: link.target,
            origin: LinkOrigin::Stored,
            label: link.label.as_deref(),
        });
        let targets = self
            .known
            .get(&note.id)
            .map_or(&[][..], |known| &known.targets);
        let in_text = targets
            .iter()
            .filter_map(|target| match self.find(target, note.id, notes) {
                FoundNote::One(target) => Some(Outgoing {
                    target,
                    origin: LinkOrigin::Text,
                    label: None,
                }),
                FoundNote::Several | FoundNote::Nothing => None,
            });
        let mut links: Vec<Outgoing<'a>> = Vec::new();
        for link in stored.chain(in_text) {
            let is_new = links.iter().all(|other| other.target != link.target);
            if is_new && link.target != note.id && self.known.contains_key(&link.target) {
                links.push(link);
            }
        }
        links
    }
}

struct Outgoing<'a> {
    target: NoteId,
    origin: LinkOrigin,
    label: Option<&'a str>,
}

/// Titles are the same if they differ only in letter case and spaces.
fn comparable(title: &str) -> String {
    title
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notes(bodies: &[&str]) -> Vec<Note> {
        bodies.iter().map(|body| Note::new(*body)).collect()
    }

    /// Who is linked with note `index`, as positions in `notes`.
    fn seen_from(notes: &[Note], index: usize) -> Vec<(usize, LinkDirection, Option<String>)> {
        LinkGraph::of(notes)
            .linked_with(notes[index].id)
            .iter()
            .map(|linked| {
                let position = notes.iter().position(|note| note.id == linked.id);
                let position = position.expect("one of the notes");
                (position, linked.direction, linked.label.clone())
            })
            .collect()
    }

    fn title(title: &str) -> LinkTarget {
        LinkTarget::Title(title.to_owned())
    }

    #[test]
    fn links_are_seen_from_both_ends() {
        use LinkDirection::{Both, Incoming, Outgoing};

        let mut notes = notes(&["0", "1", "2", "3"]);
        let ids: Vec<NoteId> = notes.iter().map(|note| note.id).collect();
        let label = |label: &str| Some(label.to_owned());
        notes[0].link_to(ids[2], Some("plan")).expect("linked");
        notes[0].link_to(ids[1], None).expect("linked");
        notes[1].link_to(ids[0], Some("idea")).expect("linked");
        notes[3].link_to(ids[0], None).expect("linked");

        assert_eq!(
            seen_from(&notes, 0),
            [
                (2, Outgoing, label("plan")),
                (1, Both, label("idea")),
                (3, Incoming, None),
            ]
        );
        assert_eq!(seen_from(&notes, 1), [(0, Both, label("idea"))]);
        assert_eq!(seen_from(&notes, 2), [(0, Incoming, label("plan"))]);
        assert_eq!(seen_from(&notes, 3), [(0, Outgoing, None)]);
        assert!(LinkGraph::of(&notes).linked_with(NoteId::new()).is_empty());
    }

    #[test]
    fn a_deleted_note_is_left_out_but_not_forgotten() {
        let mut notes = notes(&["0", "1"]);
        let deleted = NoteId::new();
        notes[0].link_to(deleted, None).expect("linked");
        assert!(seen_from(&notes, 0).is_empty());
        assert!(notes[0].is_linked_to(deleted), "it may come back");
    }

    #[test]
    fn links_in_the_text_count_like_the_others() {
        use LinkDirection::{Both, Incoming, Outgoing};

        let mut notes = notes(&["# Idea\nsee [[plan  b]]", "# Plan B", "# Log\n[[Idea]]"]);
        let by_id = format!("# Todo\n[x](floret://note/{})", notes[1].id);
        notes.push(Note::new(by_id));
        assert_eq!(
            seen_from(&notes, 0),
            [(1, Outgoing, None), (2, Incoming, None)]
        );
        assert_eq!(
            seen_from(&notes, 1),
            [(0, Incoming, None), (3, Incoming, None)]
        );

        let origins = |notes: &[Note]| -> Vec<LinkOrigin> {
            let graph = LinkGraph::of(notes);
            let linked = graph.linked_with(notes[0].id);
            linked.iter().map(|linked| linked.origin).collect()
        };
        assert_eq!(origins(&notes), [LinkOrigin::Text; 2]);
        // A stored link next to the one in the text, from either end.
        let (idea, plan, log) = (notes[0].id, notes[1].id, notes[2].id);
        notes[0].link_to(log, None).expect("linked");
        notes[1].link_to(idea, Some("why")).expect("linked");
        assert_eq!(
            seen_from(&notes, 0),
            [(2, Both, None), (1, Both, Some("why".to_owned()))]
        );
        assert_eq!(origins(&notes), [LinkOrigin::Stored; 2]);
        assert!(!notes[0].is_linked_to(plan), "only in its text");
        let graph = LinkGraph::of(&notes);
        assert!(graph.is_in_text(idea, plan, &notes));
        assert!(!graph.is_in_text(plan, idea, &notes));
        assert!(!graph.is_in_text(idea, log, &notes));
    }

    #[test]
    fn a_title_that_several_notes_have_means_the_one_nearby() {
        let mut notes = notes(&["# Plan", "# plan", "# Plan", "x", "y", "# Plan [[plan]]"]);
        for (index, category) in [(0, "Work"), (1, "Home"), (2, "Home"), (3, "Work")] {
            category.clone_into(&mut notes[index].category);
        }
        let graph = LinkGraph::of(&notes);
        let find = |from: usize, text: &str| graph.find(&title(text), notes[from].id, &notes);
        assert_eq!(find(3, "PLAN"), FoundNote::One(notes[0].id));
        assert_eq!(find(4, "plan"), FoundNote::Several);
        assert_eq!(
            find(1, "plan"),
            FoundNote::One(notes[2].id),
            "a note does not mean itself"
        );
        assert_eq!(find(0, "Plans"), FoundNote::Nothing);
        assert_eq!(find(0, ""), FoundNote::Nothing);
    }

    #[test]
    fn long_titles_are_found_in_full() {
        let long = "too long ".repeat(20);
        let mut notes = notes(&[&format!("# {long}"), "x"]);
        let graph = LinkGraph::of(&notes);
        let source = notes[1].id;
        let found = graph.find(&title(&long), source, &notes);
        assert_eq!(found, FoundNote::One(notes[0].id));

        // Nobody cuts off a title that was typed in.
        notes[0].title_override = Some(format!("{long}2"));
        let graph = LinkGraph::of(&notes);
        let find = |target| graph.find(&target, source, &notes);
        assert_eq!(find(title(&long)), FoundNote::Nothing);
        assert_eq!(
            find(title(&format!("{long}2"))),
            FoundNote::One(notes[0].id)
        );
    }

    #[test]
    fn an_id_may_be_cut_off() {
        let notes = notes(&["0", "1"]);
        let graph = LinkGraph::of(&notes);
        let find = |id: String| graph.find(&LinkTarget::Id(id), notes[0].id, &notes);
        let id = notes[1].id;
        assert_eq!(find(id.to_string()), FoundNote::One(id));
        assert_eq!(find(id.short(31)), FoundNote::One(id));
        // Made in the same moment, so they begin alike.
        assert_eq!(find(id.short(4)), FoundNote::Several);
        assert_eq!(find(NoteId::new().to_string()), FoundNote::Nothing);
        assert_eq!(find("no id".to_owned()), FoundNote::Nothing);
    }

    #[test]
    fn changes_are_followed() {
        let mut notes = notes(&["[[Plan]]", "Plam"]);
        let mut graph = LinkGraph::of(&notes);
        let source = notes[0].id;
        let is_linked = |graph: &LinkGraph| !graph.linked_with(source).is_empty();
        assert!(!is_linked(&graph));

        let version = graph.version();
        graph.update(&notes);
        assert_eq!(graph.version(), version, "nothing is new");
        notes[0].shaded = true;
        graph.update(&notes);
        assert_eq!(graph.version(), version, "nor does this matter");

        notes[1].set_body("Plan");
        graph.update(&notes);
        assert!(is_linked(&graph) && graph.version() != version);
        notes[1].title_override = Some("Other".to_owned());
        graph.update(&notes);
        assert!(!is_linked(&graph));
        notes[1].title_override = None;
        graph.update(&notes);
        assert!(is_linked(&graph));

        let target = notes[1].id;
        notes[0].set_body("no link");
        notes[0].link_to(target, None).expect("linked");
        graph.update(&notes);
        assert!(is_linked(&graph));
        let version = graph.version();
        notes.pop();
        graph.update(&notes);
        assert!(!is_linked(&graph) && graph.version() != version);
    }
}
