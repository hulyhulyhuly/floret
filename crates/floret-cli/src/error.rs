//! Failures, their exit codes and their JSON form.

use std::fmt;

use chrono::{DateTime, Utc};
use floret_core::CoreError;
use floret_core::model::{NoteId, NoteIdLookupError};
use floret_mcp::ServiceError;
use floret_platform::PlatformError;
use serde_json::{Map, Value, json};

/// What kind of failure ended the command; decides the exit code and the
/// `code` of a JSON error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// Bad command line (unknown flag, missing argument, ...).
    Usage,
    /// Well-formed but unacceptable input (bad category name, file too big).
    InvalidInput,
    NotFound,
    /// A note id prefix that matches several notes.
    Ambiguous,
    /// `--if-unmodified-since` failed: the note changed meanwhile. Or `setup`
    /// would have to replace something that is not Floret's.
    Conflict,
    /// A command that needs the running app found none.
    AppNotRunning,
    /// The data folder is busy (another process holds its lock).
    Busy,
    Io,
}

impl ErrorKind {
    pub const fn code(self) -> &'static str {
        match self {
            Self::Usage => "usage",
            Self::InvalidInput => "invalid_input",
            Self::NotFound => "not_found",
            Self::Ambiguous => "ambiguous",
            Self::Conflict => "conflict",
            Self::AppNotRunning => "app_not_running",
            Self::Busy => "busy",
            Self::Io => "io",
        }
    }

    pub const fn exit_code(self) -> u8 {
        match self {
            Self::Io => 1,
            Self::Usage | Self::InvalidInput => 2,
            Self::NotFound | Self::Ambiguous => 3,
            Self::Conflict => 4,
            Self::Busy => 5,
            Self::AppNotRunning => 6,
        }
    }

    /// Whether retrying the exact same command shortly afterwards is expected
    /// to succeed (e.g. a transient lock or a just-moved library).
    pub const fn is_retryable(self) -> bool {
        matches!(self, Self::Busy)
    }
}

/// A failure reported to the user: a message, plus machine-readable
/// details for JSON output (candidates of an ambiguous id, the stored time
/// of a conflict).
#[derive(Debug)]
pub struct CliError {
    pub kind: ErrorKind,
    pub message: String,
    details: Map<String, Value>,
}

/// Detail naming where a moved library went.
const MOVED_TO: &str = "moved_to";

pub type CliResult<T> = Result<T, CliError>;

impl CliError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            details: Map::new(),
        }
    }

    pub fn usage(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Usage, message)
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
        let mut error = Self::new(
            ErrorKind::Conflict,
            format!(
                "note {id} was edited at {stored}, after {}; read it again and retry",
                rfc3339(expected)
            ),
        );
        error
            .details
            .insert("updated_at".into(), Value::String(stored));
        error
    }

    /// For a run whose `--data-dir` names the folder the library moved out
    /// of: running it again cannot succeed, unlike a run that follows the
    /// settings.
    pub fn with_pinned_data_dir(mut self) -> Self {
        if let Some(to) = self.details.get(MOVED_TO).and_then(Value::as_str) {
            self.message = format!("the library moved to {to}; pass the new folder to --data-dir");
            self.kind = ErrorKind::Io;
        }
        self
    }

    pub fn with_detail(mut self, name: &str, value: Value) -> Self {
        self.details.insert(name.to_owned(), value);
        self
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

impl From<ServiceError> for CliError {
    fn from(error: ServiceError) -> Self {
        use floret_mcp::ErrorKind as Service;
        let kind = match error.kind {
            Service::InvalidInput | Service::ReadOnly => ErrorKind::InvalidInput,
            Service::NotFound => ErrorKind::NotFound,
            Service::Ambiguous => ErrorKind::Ambiguous,
            Service::Conflict => ErrorKind::Conflict,
            Service::Busy => ErrorKind::Busy,
            Service::AppNotRunning => ErrorKind::AppNotRunning,
            Service::Io => ErrorKind::Io,
        };
        Self {
            kind,
            details: error.details().clone(),
            message: error.message,
        }
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<CoreError> for CliError {
    fn from(error: CoreError) -> Self {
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
            CoreError::DataDirBusy
            | CoreError::DataDirLocked(_)
            | CoreError::DataDirMoved { .. } => ErrorKind::Busy,
            CoreError::Io { .. }
            | CoreError::Json { .. }
            | CoreError::MissingPlatformDir(_)
            | CoreError::Trash { .. }
            | CoreError::Migration(_) => ErrorKind::Io,
        };
        let mut failure = Self::new(kind, error.to_string());
        if let CoreError::DataDirMoved { to, .. } = &error {
            failure
                .details
                .insert(MOVED_TO.into(), json!(to.display().to_string()));
        }
        failure
    }
}

impl From<PlatformError> for CliError {
    fn from(error: PlatformError) -> Self {
        let kind = match &error {
            PlatformError::InvalidArgument { .. } => ErrorKind::InvalidInput,
            PlatformError::Occupied { .. } | PlatformError::ForeignRegistration { .. } => {
                ErrorKind::Conflict
            }
            _ => ErrorKind::Io,
        };
        Self::new(kind, error.to_string())
    }
}

impl From<NoteIdLookupError> for CliError {
    fn from(error: NoteIdLookupError) -> Self {
        let message = error.to_string();
        match error {
            NoteIdLookupError::Invalid(_) => Self::invalid(message),
            NoteIdLookupError::NotFound(_) => Self::not_found(message),
            NoteIdLookupError::Ambiguous { candidates, .. } => {
                let mut error = Self::new(ErrorKind::Ambiguous, message);
                let candidates = candidates.iter().map(|id| json!(id.to_string())).collect();
                error
                    .details
                    .insert("candidates".into(), Value::Array(candidates));
                error
            }
        }
    }
}

/// The form every time is printed in: what `--if-unmodified-since` takes.
pub fn rfc3339(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_codes_follow_the_documented_contract() {
        let cases = [
            (ErrorKind::Io, 1, false),
            (ErrorKind::Usage, 2, false),
            (ErrorKind::InvalidInput, 2, false),
            (ErrorKind::NotFound, 3, false),
            (ErrorKind::Ambiguous, 3, false),
            (ErrorKind::Conflict, 4, false),
            (ErrorKind::Busy, 5, true),
            (ErrorKind::AppNotRunning, 6, false),
        ];
        for (kind, code, retryable) in cases {
            assert_eq!(kind.exit_code(), code, "{kind:?}");
            assert_eq!(kind.is_retryable(), retryable, "{kind:?}");
        }
    }

    #[test]
    fn core_errors_map_to_kinds() {
        let id = NoteId::new();
        assert_eq!(
            CliError::from(CoreError::NoteNotFound(id)).kind,
            ErrorKind::NotFound
        );
        assert_eq!(
            CliError::from(CoreError::CategoryExists("Work".into())).kind,
            ErrorKind::InvalidInput
        );
        assert_eq!(CliError::from(CoreError::DataDirBusy).kind, ErrorKind::Busy);
        assert_eq!(
            CliError::from(CoreError::DataDirMoved {
                from: "/old".into(),
                to: "/new".into(),
            })
            .kind,
            ErrorKind::Busy
        );
    }

    #[test]
    fn a_moved_library_is_only_retryable_when_the_settings_are_followed() {
        let moved = || {
            CliError::from(CoreError::DataDirMoved {
                from: "/old".into(),
                to: "/new".into(),
            })
        };
        assert!(moved().kind.is_retryable());
        let pinned = moved().with_pinned_data_dir();
        assert_eq!(pinned.kind.exit_code(), 1);
        assert_eq!(pinned.to_json()["error"]["retryable"], false);
        assert_eq!(pinned.to_json()["error"]["moved_to"], "/new");
        assert!(pinned.message.contains("--data-dir"));

        let busy = CliError::from(CoreError::DataDirBusy).with_pinned_data_dir();
        assert_eq!(busy.kind, ErrorKind::Busy);
    }

    #[test]
    fn json_errors_carry_code_message_and_details() {
        let a: NoteId = "0193a4b2-0000-7000-8000-000000000001".parse().expect("id");
        let b: NoteId = "0193a4b2-0000-7000-8000-000000000002".parse().expect("id");
        let error = CliError::from(NoteIdLookupError::Ambiguous {
            query: "0193".into(),
            candidates: vec![a, b],
        });
        let json = error.to_json();
        assert_eq!(json["error"]["code"], "ambiguous");
        assert!(
            json["error"]["message"]
                .as_str()
                .is_some_and(|m| !m.is_empty())
        );
        assert_eq!(json["error"]["candidates"][1], b.to_string());

        let stored = DateTime::parse_from_rfc3339("2026-02-01T10:00:00.5Z")
            .expect("time")
            .with_timezone(&Utc);
        let conflict = CliError::conflict(a, stored, stored - chrono::Duration::seconds(1));
        assert_eq!(conflict.kind.exit_code(), 4);
        assert_eq!(
            conflict.to_json()["error"]["updated_at"],
            "2026-02-01T10:00:00.500Z"
        );
    }
}
