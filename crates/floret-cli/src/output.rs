//! Everything the CLI prints: the JSON shapes and the plain-text views.
//!
//! All output goes through [`stdout`] and [`stderr`], which, unlike
//! `println!`, never panic: a closed pipe (`floret-cli note list | head -1`)
//! just ends the output. Any other failure to write stdout is reported, so a
//! full disk never passes off a truncated file as a successful run.

use std::io::{self, Write};

use chrono::{DateTime, Utc};
use floret_core::links::{LinkDirection, LinkedNote};
use floret_core::markdown::TaskItem;
use floret_core::model::{Note, NoteColor, NoteId};
use floret_core::storage::NoteVersion;
use serde::Serialize;
use serde_json::Value;

use crate::args::Layer;
use crate::error::rfc3339;

/// Writes `text` to stdout as is.
pub fn stdout(text: &str) -> io::Result<()> {
    write_ignoring_closed_pipe(&mut io::stdout().lock(), text)
}

/// Writes `text` to stderr as is.
pub fn stderr(text: &str) {
    // Nothing sensible remains to report a failed write to.
    let _ = write_ignoring_closed_pipe(&mut io::stderr().lock(), text);
}

fn write_ignoring_closed_pipe(out: &mut impl Write, text: &str) -> io::Result<()> {
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Err(error) if error.kind() != io::ErrorKind::BrokenPipe => Err(error),
        _ => Ok(()),
    }
}

/// Pretty JSON plus a newline.
pub fn json_text(value: &impl Serialize) -> String {
    let mut text = serde_json::to_string_pretty(value)
        .unwrap_or_else(|error| format!(r#"{{"error":{{"code":"io","message":"{error}"}}}}"#));
    text.push('\n');
    text
}

/// What a command produced: a JSON document and its plain-text rendering.
pub struct Report {
    pub json: Value,
    pub text: String,
}

impl Report {
    pub fn new(json: Value, text: impl Into<String>) -> Self {
        Self {
            json,
            text: text.into(),
        }
    }
}

/// How notes are named in output: the shortest id prefix that tells every
/// note of the library apart (at least [`SHORT_ID_MIN_LEN`] digits), as git
/// abbreviates commits.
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
            len: floret_core::model::unique_prefix_len(&ids, SHORT_ID_MIN_LEN),
        }
    }

    pub fn of(&self, id: NoteId) -> String {
        id.short(self.len)
    }
}

/// A note in listings: everything but the body.
#[derive(Debug, Serialize)]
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
    /// Pass back as `--if-unmodified-since` to refuse lost updates.
    pub updated_at: String,
}

/// A note with its body.
#[derive(Debug, Serialize)]
pub struct NoteDetail {
    #[serde(flatten)]
    pub summary: NoteSummary,
    pub body: String,
}

const EXCERPT_CHARS: usize = 120;

impl NoteSummary {
    pub fn new(note: &Note, short_ids: &ShortIds) -> Self {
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

    fn display_title(&self) -> &str {
        self.title.as_deref().unwrap_or("(untitled)")
    }
}

impl NoteDetail {
    pub fn new(note: &Note, short_ids: &ShortIds) -> Self {
        Self {
            summary: NoteSummary::new(note, short_ids),
            body: note.body.clone(),
        }
    }
}

/// An earlier text of a note as listed by `note history`.
#[derive(Debug, Serialize)]
pub struct VersionSummary {
    /// Names the version in `note history` and `note restore`.
    pub saved_at: String,
    /// Length of the text in characters.
    pub chars: usize,
    pub excerpt: String,
}

impl From<&NoteVersion> for VersionSummary {
    fn from(version: &NoteVersion) -> Self {
        Self {
            saved_at: rfc3339(version.saved_at),
            chars: version.body.chars().count(),
            excerpt: Note::new(version.body.as_str()).excerpt(EXCERPT_CHARS),
        }
    }
}

/// Task checkboxes as listed by `task list`.
#[derive(Debug, Serialize)]
pub struct TaskView {
    pub index: usize,
    pub checked: bool,
    pub text: String,
}

impl From<TaskItem> for TaskView {
    fn from(task: TaskItem) -> Self {
        Self {
            index: task.index,
            checked: task.checked,
            text: task.text,
        }
    }
}

/// A note at the other end of a link, as listed by `link list`.
#[derive(Debug, Serialize)]
pub struct LinkView {
    pub direction: LinkDirection,
    pub label: Option<String>,
    pub note: NoteSummary,
}

impl LinkView {
    pub fn new(linked: &LinkedNote<'_>, short_ids: &ShortIds) -> Self {
        Self {
            direction: linked.direction,
            label: linked.label.map(str::to_owned),
            note: NoteSummary::new(linked.note, short_ids),
        }
    }
}

// ----- Plain-text views ------------------------------------------------

/// One line per note, in columns.
pub fn note_table(notes: &[NoteSummary]) -> String {
    if notes.is_empty() {
        return "No notes.\n".to_owned();
    }
    let id_width = column_width("ID", notes.iter().map(|note| note.short_id.as_str()));
    let category_width = column_width(
        "CATEGORY",
        notes
            .iter()
            .map(|note| note.category.as_deref().unwrap_or("-")),
    );
    let mut text = format!(
        "{:id_width$}  {:3}  {:4}  {:6}  {:category_width$}  TITLE\n",
        "ID", "PIN", "TILE", "COLOR", "CATEGORY"
    );
    for note in notes {
        text.push_str(&format!(
            "{:id_width$}  {:3}  {:4}  {:6}  {:category_width$}  {}\n",
            note.short_id,
            if note.pinned { "*" } else { "" },
            if note.tile_open { "*" } else { "" },
            color_name(note.color),
            note.category.as_deref().unwrap_or("-"),
            note.display_title(),
        ));
    }
    text
}

/// A note's fields, then its body.
pub fn note_text(note: &NoteDetail) -> String {
    let summary = &note.summary;
    let mut text = note_header(summary);
    text.push('\n');
    text.push_str(&note.body);
    if !note.body.ends_with('\n') {
        text.push('\n');
    }
    text
}

/// A note's fields, one per line.
pub fn note_header(summary: &NoteSummary) -> String {
    format!(
        "id:       {}\n\
         title:    {}\n\
         category: {}\n\
         color:    {}\n\
         pinned:   {}\n\
         tile:     {}\n\
         created:  {}\n\
         updated:  {}\n",
        summary.id,
        summary.display_title(),
        summary.category.as_deref().unwrap_or("-"),
        color_name(summary.color),
        yes_no(summary.pinned),
        if summary.tile_open {
            format!("open ({})", layer_name(summary.layer))
        } else {
            "closed".to_owned()
        },
        summary.created_at,
        summary.updated_at,
    )
}

/// `<verb> <short id> <title>`, plus whether the app was told.
pub fn note_line(verb: &str, summary: &NoteSummary, gui_notified: bool) -> String {
    format!(
        "{verb} {} {}{}\n",
        summary.short_id,
        summary.display_title(),
        notified_suffix(gui_notified)
    )
}

pub fn notified_suffix(gui_notified: bool) -> &'static str {
    if gui_notified {
        " (the app shows it)"
    } else {
        ""
    }
}

/// One line per version, in columns.
pub fn version_table(versions: &[VersionSummary]) -> String {
    if versions.is_empty() {
        return "No earlier versions.\n".to_owned();
    }
    let time_width = column_width(
        "VERSION",
        versions.iter().map(|version| version.saved_at.as_str()),
    );
    let mut text = format!("{:time_width$}  {:>7}  TEXT\n", "VERSION", "CHARS");
    for version in versions {
        text.push_str(&format!(
            "{:time_width$}  {:>7}  {}\n",
            version.saved_at, version.chars, version.excerpt
        ));
    }
    text
}

pub fn task_table(tasks: &[TaskView]) -> String {
    if tasks.is_empty() {
        return "No tasks.\n".to_owned();
    }
    tasks
        .iter()
        .map(|task| {
            format!(
                "{:>3}  [{}] {}\n",
                task.index,
                if task.checked { "x" } else { " " },
                task.text
            )
        })
        .collect()
}

/// One line per linked note, in columns.
pub fn link_table(links: &[LinkView]) -> String {
    if links.is_empty() {
        return "No links.\n".to_owned();
    }
    let id_width = column_width("ID", links.iter().map(|link| link.note.short_id.as_str()));
    let label_width = column_width(
        "LABEL",
        links
            .iter()
            .map(|link| link.label.as_deref().unwrap_or("-")),
    );
    let mut text = format!(
        "{:id_width$}  {:9}  {:label_width$}  TITLE\n",
        "ID", "DIRECTION", "LABEL"
    );
    for link in links {
        text.push_str(&format!(
            "{:id_width$}  {:9}  {:label_width$}  {}\n",
            link.note.short_id,
            direction_name(link.direction),
            link.label.as_deref().unwrap_or("-"),
            link.note.display_title(),
        ));
    }
    text
}

/// `<verb> <short id> <title> -> <short id> <title>`, plus whether the app was
/// told.
pub fn link_line(
    verb: &str,
    note: &NoteSummary,
    target: &NoteSummary,
    gui_notified: bool,
) -> String {
    format!(
        "{verb} {} {} -> {} {}{}\n",
        note.short_id,
        note.display_title(),
        target.short_id,
        target.display_title(),
        notified_suffix(gui_notified)
    )
}

pub fn color_name(color: NoteColor) -> &'static str {
    match color {
        NoteColor::Yellow => "yellow",
        NoteColor::Green => "green",
        NoteColor::Blue => "blue",
        NoteColor::Pink => "pink",
        NoteColor::Purple => "purple",
        NoteColor::Gray => "gray",
    }
}

pub fn layer_name(layer: Layer) -> &'static str {
    match layer {
        Layer::Normal => "normal",
        Layer::AlwaysOnTop => "always-on-top",
        Layer::Desktop => "desktop",
    }
}

fn direction_name(direction: LinkDirection) -> &'static str {
    match direction {
        LinkDirection::Outgoing => "outgoing",
        LinkDirection::Incoming => "incoming",
        LinkDirection::Both => "both",
    }
}

pub fn time_text(time: DateTime<Utc>) -> String {
    rfc3339(time)
}

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

fn column_width<'a>(header: &str, values: impl Iterator<Item = &'a str>) -> usize {
    values
        .map(|value| value.chars().count())
        .chain([header.len()])
        .max()
        .unwrap_or(header.len())
}

#[cfg(test)]
mod tests {
    use floret_core::model::NoteKind;

    use super::*;

    struct Failing(io::ErrorKind);

    impl Write for Failing {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(self.0.into())
        }

        fn flush(&mut self) -> io::Result<()> {
            Err(self.0.into())
        }
    }

    #[test]
    fn only_a_closed_pipe_is_ignored() {
        let mut closed = Failing(io::ErrorKind::BrokenPipe);
        assert!(write_ignoring_closed_pipe(&mut closed, "text").is_ok());
        let mut full = Failing(io::ErrorKind::StorageFull);
        let error = write_ignoring_closed_pipe(&mut full, "text").expect_err("reported");
        assert_eq!(error.kind(), io::ErrorKind::StorageFull);
        // A buffered writer only fails when flushed.
        let mut buffered = io::BufWriter::new(Failing(io::ErrorKind::StorageFull));
        assert!(write_ignoring_closed_pipe(&mut buffered, "text").is_err());
    }

    #[test]
    fn summaries_describe_notes_for_scripts() {
        let mut note = Note::new("# Groceries\n\n- [ ] milk\n");
        note.category = "Home".into();
        note.kind = NoteKind::Tile;
        note.tile_open = true;
        let summary = NoteSummary::new(&note, &ShortIds::for_notes(std::slice::from_ref(&note)));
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
        let untitled = NoteSummary::new(&Note::new(""), &ShortIds { len: 8 });
        assert_eq!(
            serde_json::to_value(&untitled).expect("json")["title"],
            Value::Null
        );
        assert_eq!(
            serde_json::to_value(&untitled).expect("json")["category"],
            Value::Null
        );
    }

    #[test]
    fn layer_and_color_names_match_their_json_and_flags() {
        for layer in [Layer::Normal, Layer::AlwaysOnTop, Layer::Desktop] {
            assert_eq!(
                serde_json::to_value(layer).expect("json"),
                layer_name(layer)
            );
        }
        for color in NoteColor::ALL {
            assert_eq!(
                serde_json::to_value(color).expect("json"),
                color_name(color)
            );
        }
    }

    #[test]
    fn direction_names_match_their_json() {
        for direction in [
            LinkDirection::Outgoing,
            LinkDirection::Incoming,
            LinkDirection::Both,
        ] {
            assert_eq!(
                serde_json::to_value(direction).expect("json"),
                direction_name(direction)
            );
        }
    }

    #[test]
    fn tables_align_and_mark_flags() {
        let mut pinned = Note::new("Pinned one");
        pinned.pinned = true;
        let notes = [pinned, Note::new("")];
        let ids = ShortIds::for_notes(&notes);
        let rows: Vec<NoteSummary> = notes
            .iter()
            .map(|note| NoteSummary::new(note, &ids))
            .collect();
        let table = note_table(&rows);
        let lines: Vec<&str> = table.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].starts_with("ID"));
        assert!(lines[1].contains('*') && lines[1].ends_with("Pinned one"));
        assert!(lines[2].ends_with("(untitled)"));
        assert_eq!(note_table(&[]), "No notes.\n");
    }
}
