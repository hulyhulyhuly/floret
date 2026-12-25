use std::path::PathBuf;

use chrono::{DateTime, Utc};

use crate::model::NoteId;

/// Errors produced by the core crate.
#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("invalid JSON in {path}: {source}")]
    Json {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },

    #[error("note {0} not found")]
    NoteNotFound(NoteId),

    /// The note has no earlier version from that time (any more).
    #[error("note {id} has no version saved at {saved_at}")]
    VersionNotFound { id: NoteId, saved_at: DateTime<Utc> },

    #[error("could not resolve the platform {0} directory")]
    MissingPlatformDir(&'static str),

    #[error("failed to move {path} to the trash: {source}")]
    Trash {
        path: PathBuf,
        #[source]
        source: trash::Error,
    },

    /// The name violates [`crate::model::CategoryName`]'s rules.
    #[error("invalid category name {0:?}")]
    InvalidCategory(String),

    #[error("category {0:?} already exists")]
    CategoryExists(String),

    #[error("category {0:?} not found")]
    CategoryNotFound(String),

    /// See [`crate::links`].
    #[error("{0}")]
    InvalidLink(&'static str),

    /// The extension is not in [`crate::storage::IMAGE_EXTENSIONS`].
    #[error("unsupported image extension {0:?}")]
    InvalidImageExtension(String),

    #[error("refusing to store an empty image")]
    EmptyImage,

    /// A relative path tried to escape the directory it is confined to.
    #[error("path {0} escapes its allowed directory")]
    PathTraversal(PathBuf),

    /// Only Markdown and plain-text files can be imported as notes.
    #[error("unsupported import file {0}")]
    UnsupportedImportFile(PathBuf),

    #[error("data directory migration failed: {0}")]
    Migration(String),

    /// A file or buffer exceeds the size Floret is willing to load or store,
    /// e.g. an import of a multi-gigabyte log or a device file such as
    /// `/dev/zero` that never ends.
    #[error("{what} is too large ({size} bytes; the limit is {limit} bytes)")]
    TooLarge {
        what: &'static str,
        size: u64,
        limit: u64,
    },

    /// The data folder is being copied elsewhere; writes would be lost, so
    /// they are refused until the move finishes.
    #[error("the data folder is being moved; try again when the move has finished")]
    DataDirBusy,

    /// Another process kept the data folder's lock file (`.floret.lock`)
    /// locked longer than [`crate::storage::FsNoteStore`] waits; nothing was
    /// read or written.
    #[error("the data folder {0} is locked by another Floret process; try again")]
    DataDirLocked(PathBuf),

    /// The library was moved out of `from` (it holds a
    /// [`crate::storage::MOVED_MARKER_FILE_NAME`] marker): what is left there
    /// is a stale copy, so nothing is read from or written to it. Resolving
    /// the data folder again (from the settings) finds `to`.
    #[error("the library in {from} moved to {to}; run the command again")]
    DataDirMoved { from: PathBuf, to: PathBuf },
}

impl CoreError {
    pub(crate) fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Self::Io {
            path: path.into(),
            source,
        }
    }

    pub(crate) fn json(path: impl Into<PathBuf>, source: serde_json::Error) -> Self {
        Self::Json {
            path: path.into(),
            source,
        }
    }

    /// Whether this is an I/O error caused by a missing file or directory.
    pub fn is_not_found(&self) -> bool {
        matches!(self, Self::Io { source, .. } if source.kind() == std::io::ErrorKind::NotFound)
    }
}

pub type Result<T, E = CoreError> = std::result::Result<T, E>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn not_found_is_detected_only_for_io_not_found() {
        let missing = CoreError::io("x", std::io::Error::from(std::io::ErrorKind::NotFound));
        let denied = CoreError::io(
            "x",
            std::io::Error::from(std::io::ErrorKind::PermissionDenied),
        );
        assert!(missing.is_not_found());
        assert!(!denied.is_not_found());
        assert!(!CoreError::EmptyImage.is_not_found());
    }

    #[test]
    fn messages_include_the_offending_value() {
        assert_eq!(
            CoreError::InvalidCategory("a/b".into()).to_string(),
            r#"invalid category name "a/b""#
        );
        assert!(
            CoreError::PathTraversal(PathBuf::from("images/../x"))
                .to_string()
                .contains("images")
        );
        let too_large = CoreError::TooLarge {
            what: "image",
            size: 11,
            limit: 10,
        }
        .to_string();
        assert!(
            too_large.contains("image") && too_large.contains("11") && too_large.contains("10")
        );
    }
}
