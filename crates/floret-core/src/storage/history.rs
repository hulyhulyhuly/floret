//! Earlier versions of a note's text.
//!
//! `history/<uuid>.jsonl` holds one JSON object per line, oldest first. One
//! file per note keeps a data folder of thousands of notes small in entries,
//! and one version per line means a damaged line costs only that version.
//!
//! This module is the file format and its limits; [`super::FsNoteStore`]
//! decides when a text is worth keeping and does the locking.

use std::path::Path;

use chrono::{DateTime, SubsecRound as _, TimeDelta, Utc};
use serde::{Deserialize, Serialize};

use super::write_atomic;
use crate::error::{CoreError, Result};

/// Most versions kept per note; the oldest go first.
const MAX_VERSIONS: usize = 50;
/// Most text kept per note, in bytes. The newest version is always kept, so
/// that even an edit to a huge imported file can be taken back.
const MAX_TOTAL_BYTES: usize = 4 * 1024 * 1024;

/// A text a note had before an edit replaced it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteVersion {
    /// When this text was written, in whole milliseconds. Unique within a
    /// note, so it also identifies the version.
    pub saved_at: DateTime<Utc>,
    pub body: String,
}

/// The versions in the file at `path`, oldest first; none if it is missing.
/// Lines that are not a version are skipped with a warning.
pub(super) fn read(path: &Path) -> Result<Vec<NoteVersion>> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(CoreError::io(path, e)),
    };
    let versions = bytes
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.trim_ascii().is_empty())
        .filter_map(|line| match serde_json::from_slice(line) {
            Ok(version) => Some(version),
            Err(error) => {
                tracing::warn!(path = %path.display(), %error, "skipping an unreadable version");
                None
            }
        })
        .collect();
    Ok(versions)
}

/// Adds `body`, written at `saved_at`, as the newest version and drops what
/// exceeds the limits. Nothing is written if it is the newest already.
pub(super) fn append(path: &Path, body: &str, saved_at: DateTime<Utc>) -> Result<()> {
    let mut versions = read(path)?;
    if !push(&mut versions, body, saved_at) {
        return Ok(());
    }
    let mut out = Vec::new();
    for version in &versions {
        serde_json::to_writer(&mut out, version).map_err(|e| CoreError::json(path, e))?;
        out.push(b'\n');
    }
    write_atomic(path, &out)
}

fn push(versions: &mut Vec<NoteVersion>, body: &str, saved_at: DateTime<Utc>) -> bool {
    let mut saved_at = saved_at.trunc_subsecs(3);
    if let Some(newest) = versions.last() {
        if newest.body == body {
            return false;
        }
        // File times can repeat or go backwards (a restored backup, a clock
        // that was set); the order and the identity of versions must not.
        saved_at = saved_at.max(newest.saved_at + TimeDelta::milliseconds(1));
    }
    versions.push(NoteVersion {
        saved_at,
        body: body.to_owned(),
    });

    let mut total = 0;
    let kept = versions
        .iter()
        .rev()
        .take(MAX_VERSIONS)
        .take_while(|version| {
            total += version.body.len();
            total <= MAX_TOTAL_BYTES
        })
        .count()
        .max(1);
    versions.drain(..versions.len() - kept);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(ms: i64) -> DateTime<Utc> {
        DateTime::from_timestamp_millis(ms).expect("timestamp")
    }

    fn bodies(versions: &[NoteVersion]) -> Vec<&str> {
        versions
            .iter()
            .map(|version| version.body.as_str())
            .collect()
    }

    #[test]
    fn versions_round_trip_through_the_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("note.jsonl");
        assert!(read(&path).expect("missing file").is_empty());

        append(&path, "# One\r\n中文 \"quoted\"\n", at(1_000)).expect("append");
        append(&path, "two", at(2_000)).expect("append");
        let versions = read(&path).expect("read");
        assert_eq!(bodies(&versions), ["# One\r\n中文 \"quoted\"\n", "two"]);
        assert_eq!(versions[0].saved_at, at(1_000));
        let lines = std::fs::read_to_string(&path).expect("read");
        assert_eq!(lines.lines().count(), 2, "one version per line");
    }

    #[test]
    fn a_damaged_line_costs_only_its_version() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("note.jsonl");
        append(&path, "one", at(1_000)).expect("append");
        let mut contents = std::fs::read_to_string(&path).expect("read");
        contents.push_str("{ half a li\n\n");
        std::fs::write(&path, contents).expect("write");
        append(&path, "two", at(2_000)).expect("append");
        assert_eq!(bodies(&read(&path).expect("read")), ["one", "two"]);
    }

    #[test]
    fn versions_have_distinct_ascending_times() {
        let mut versions = Vec::new();
        assert!(push(&mut versions, "a", at(5_000)));
        assert!(!push(&mut versions, "a", at(6_000)), "already the newest");
        assert!(push(&mut versions, "b", at(5_000)));
        assert!(
            push(&mut versions, "a", at(1_000)),
            "older texts may return"
        );
        let times: Vec<_> = versions.iter().map(|version| version.saved_at).collect();
        assert_eq!(times, [at(5_000), at(5_001), at(5_002)]);
        // Finer than the format shows would make a version unaddressable.
        assert!(push(
            &mut versions,
            "c",
            at(9_000) + TimeDelta::microseconds(1)
        ));
        assert_eq!(versions[3].saved_at, at(9_000));
    }

    #[test]
    fn the_oldest_versions_go_first() {
        let mut versions = Vec::new();
        for i in 0..MAX_VERSIONS + 3 {
            push(&mut versions, &i.to_string(), at(i64::try_from(i).unwrap()));
        }
        assert_eq!(versions.len(), MAX_VERSIONS);
        assert_eq!(versions[0].body, "3");

        let half = "x".repeat(MAX_TOTAL_BYTES / 2);
        push(&mut versions, &half, at(1_000));
        push(&mut versions, &"y".repeat(MAX_TOTAL_BYTES / 2), at(2_000));
        assert_eq!(versions.len(), 2, "text beyond the limit is dropped");

        let huge = "z".repeat(MAX_TOTAL_BYTES + 1);
        push(&mut versions, &huge, at(3_000));
        assert_eq!(bodies(&versions), [huge.as_str()], "the newest stays");
    }
}
