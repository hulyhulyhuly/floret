//! Failures of a note operation and their machine-readable form.
//!
//! The `code` strings and the `{"error": {...}}` shape are the same as
//! `floret-cli --json` prints, so an agent can handle both front ends with
//! one set of rules.

use std::fmt;

use chrono::{DateTime, Utc};
use floret_core::CoreError;
use floret_core::model::NoteId;
use serde_json::{Map, Value, json};

use crate::note_id::NoteIdLookupError;
use crate::output::rfc3339;

/// What kind of failure ended an operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// Well-formed but unacceptable input (bad category, unknown field,
    /// nothing to change, body too large, ...).
    InvalidInput,
    /// No such note or category.
    NotFound,
    /// A note id prefix that matches several notes.
    Ambiguous,
    /// `if_unmodified_since` failed: the note changed after the caller read it.
    Conflict,
    /// The server was started with `--read-only`.
    ReadOnly,
    /// An operation that needs the running app found none.
    AppNotRunning,
    /// The data folder is busy (being moved, or locked by another process).
    Busy,
    Io,
}

impl ErrorKind {
    /// The stable `code` of a JSON error.
    pub const fn code(self) -> &'static str {
        match self {
            Self::InvalidInput => "invalid_input",
            Self::NotFound => "not_found",
            Self::Ambiguous => "ambiguous",
            Self::Conflict => "conflict",
            Self::ReadOnly => "read_only",
            Self::AppNotRunning => "app_not_running",
            Self::Busy => "busy",
            Self::Io => "io",
        }
    }

    /// Whether retrying the same operation after a short delay may succeed.
    pub const fn is_retryable(self) -> bool {
        matches!(self, Self::Busy)
    }
}

/// A failed operation: a message for people and models, plus details for
/// programs (the candidates of an ambiguous id, the stored time of a
/// conflict).
#[derive(Debug, Clone, PartialEq)]
pub struct ServiceError {
    pub kind: ErrorKind,
    pub message: String,
    details: Map<String, Value>,
}

/// Detail naming where a moved library went.
const MOVED_TO: &str = "moved_to";

pub type ServiceResult<T> = Result<T, ServiceError>;

impl ServiceError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            details: Map::new(),
        }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::InvalidInput, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::NotFound, message)
    }

    /// The note was edited at `stored`, after the time the caller expected.
    pub fn conflict(id: NoteId, stored: DateTime<Utc>, expected: DateTime<Utc>) -> Self {
        let stored = rfc3339(stored);
        Self::new(
            ErrorKind::Conflict,
            format!(
                "note {id} was edited at {stored}, after {}; read it again and retry",
                rfc3339(expected)
            ),
        )
        .with_detail("updated_at", Value::String(stored))
    }

    pub fn with_detail(mut self, key: &str, value: Value) -> Self {
        self.details.insert(key.to_owned(), value);
        self
    }

    /// Whether the library was moved out of the folder in use.
    pub(crate) fn is_library_moved(&self) -> bool {
        self.details.contains_key(MOVED_TO)
    }

    /// Machine-readable extras, merged into [`Self::to_json`].
    pub fn details(&self) -> &Map<String, Value> {
        &self.details
    }

    /// `{"error": {"code": ..., "message": ..., "retryable": ..., ...details}}`.
    pub fn to_json(&self) -> Value {
        let mut error = Map::new();
        error.insert("code".into(), json!(self.kind.code()));
        error.insert("message".into(), json!(self.message));
        error.insert("retryable".into(), json!(self.kind.is_retryable()));
        error.extend(self.details.clone());
        json!({ "error": error })
    }
}

impl fmt::Display for ServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind.code(), self.message)
    }
}

impl std::error::Error for ServiceError {}

impl From<CoreError> for ServiceError {
    fn from(error: CoreError) -> Self {
        // Not `busy`: retrying against the same folder can never succeed.
        // [`crate::McpService`] follows the move itself where it may, so this
        // only reaches a caller when a restart is needed.
        if let CoreError::DataDirMoved { from, to } = &error {
            let message = format!(
                "the library in {} moved to {}; restart this server to use it (if it was \
                 started with --data-dir or --home, point that flag at the new location first)",
                from.display(),
                to.display()
            );
            return Self::new(ErrorKind::Io, message)
                .with_detail(MOVED_TO, json!(to.display().to_string()));
        }
        let kind = match &error {
            CoreError::NoteNotFound(_)
            | CoreError::VersionNotFound { .. }
            | CoreError::CategoryNotFound(_) => ErrorKind::NotFound,
            CoreError::InvalidCategory(_)
            | CoreError::CategoryExists(_)
            | CoreError::InvalidImageExtension(_)
            | CoreError::EmptyImage
            | CoreError::PathTraversal(_)
            | CoreError::UnsupportedImportFile(_)
            | CoreError::TooLarge { .. }
            | CoreError::InvalidLink(_) => ErrorKind::InvalidInput,
            CoreError::DataDirBusy | CoreError::DataDirLocked(_) => ErrorKind::Busy,
            // `DataDirMoved` returned above.
            CoreError::DataDirMoved { .. }
            | CoreError::Io { .. }
            | CoreError::Json { .. }
            | CoreError::MissingPlatformDir(_)
            | CoreError::Trash { .. }
            | CoreError::Migration(_) => ErrorKind::Io,
        };
        Self::new(kind, error.to_string())
    }
}

impl From<NoteIdLookupError> for ServiceError {
    fn from(error: NoteIdLookupError) -> Self {
        let message = error.to_string();
        match error {
            NoteIdLookupError::Invalid(_) => Self::invalid(message),
            NoteIdLookupError::NotFound(_) => Self::not_found(message),
            NoteIdLookupError::Ambiguous { candidates, .. } => {
                let candidates = candidates.iter().map(|id| json!(id.to_string())).collect();
                Self::new(ErrorKind::Ambiguous, message)
                    .with_detail("candidates", Value::Array(candidates))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_errors_map_to_kinds() {
        let id = NoteId::new();
        let kind = |error: CoreError| ServiceError::from(error).kind;
        assert_eq!(kind(CoreError::NoteNotFound(id)), ErrorKind::NotFound);
        assert_eq!(
            kind(CoreError::CategoryNotFound("x".into())),
            ErrorKind::NotFound
        );
        assert_eq!(
            kind(CoreError::InvalidCategory("a/b".into())),
            ErrorKind::InvalidInput
        );
        assert_eq!(
            kind(CoreError::CategoryExists("Work".into())),
            ErrorKind::InvalidInput
        );
        assert_eq!(kind(CoreError::DataDirBusy), ErrorKind::Busy);
        assert_eq!(
            kind(CoreError::DataDirLocked("/tmp/floret".into())),
            ErrorKind::Busy
        );
        assert_eq!(
            kind(CoreError::DataDirMoved {
                from: "/old".into(),
                to: "/new".into(),
            }),
            ErrorKind::Io
        );
        assert_eq!(kind(CoreError::MissingPlatformDir("data")), ErrorKind::Io);
    }

    #[test]
    fn json_errors_carry_code_message_and_details() {
        let a: NoteId = "0193a4b2-0000-7000-8000-000000000001".parse().expect("id");
        let b: NoteId = "0193a4b2-0000-7000-8000-000000000002".parse().expect("id");
        let error = ServiceError::from(NoteIdLookupError::Ambiguous {
            query: "0193".into(),
            candidates: vec![a, b],
        });
        let json = error.to_json();
        assert_eq!(json["error"]["code"], "ambiguous");
        assert_eq!(json["error"]["retryable"], false);
        assert!(
            json["error"]["message"]
                .as_str()
                .is_some_and(|m| m.contains("2 notes"))
        );
        assert_eq!(json["error"]["candidates"][1], b.to_string());

        let busy = ServiceError::from(CoreError::DataDirBusy);
        assert_eq!(busy.to_json()["error"]["code"], "busy");
        assert_eq!(busy.to_json()["error"]["retryable"], true);

        let locked = ServiceError::from(CoreError::DataDirLocked("/tmp/floret".into()));
        assert_eq!(locked.to_json()["error"]["code"], "busy");
        assert_eq!(locked.to_json()["error"]["retryable"], true);

        let moved = ServiceError::from(CoreError::DataDirMoved {
            from: "/old".into(),
            to: "/new".into(),
        });
        assert_eq!(moved.to_json()["error"]["code"], "io");
        assert_eq!(moved.to_json()["error"]["retryable"], false);
        assert_eq!(moved.to_json()["error"]["moved_to"], "/new");

        let stored = DateTime::parse_from_rfc3339("2026-02-01T10:00:00.5Z")
            .expect("time")
            .with_timezone(&Utc);
        let conflict = ServiceError::conflict(a, stored, stored - chrono::Duration::seconds(1));
        assert_eq!(conflict.kind, ErrorKind::Conflict);
        assert_eq!(
            conflict.to_json()["error"]["updated_at"],
            "2026-02-01T10:00:00.500Z"
        );
        assert!(conflict.to_string().starts_with("conflict: note "));
    }

    #[test]
    fn lookup_errors_map_to_kinds() {
        assert_eq!(
            ServiceError::from(NoteIdLookupError::Invalid("x".into())).kind,
            ErrorKind::InvalidInput
        );
        assert_eq!(
            ServiceError::from(NoteIdLookupError::NotFound("abcd".into())).kind,
            ErrorKind::NotFound
        );
    }
}
