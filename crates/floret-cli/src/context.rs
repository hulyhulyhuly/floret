//! Runtime context shared by every `floret-cli` subcommand: resolved
//! folders, open store and optional IPC bridge to a running Floret app.

use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};

use floret_core::config::AppConfig;
use floret_core::model::{Note, NoteColor, NoteId, resolve_note_id};
use floret_core::storage::{AppDirs, FsNoteStore, MAX_IMPORT_BYTES, read_bounded};
use floret_platform::single_instance::{
    DEFAULT_NOTIFY_TIMEOUT, InstanceMessage, notify_running_primary,
    notify_running_primary_with_key,
};

use crate::args::BodySource;
use crate::error::{CliError, CliResult, ErrorKind};

/// How the CLI reaches a running Floret GUI instance, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotifyMode {
    Disabled,
    DefaultApp,
    CustomKey(String),
}

impl NotifyMode {
    /// Whom to tell about changes in the library at `data_dir`, which `--home`
    /// or `--data-dir` may have chosen.
    pub fn resolve(
        home: Option<&Path>,
        data_dir_override: Option<&Path>,
        data_dir: &Path,
        no_notify: bool,
        instance_key: Option<String>,
    ) -> Self {
        if no_notify {
            Self::Disabled
        } else if let Some(key) = instance_key {
            Self::CustomKey(key)
        } else if (home.is_some() || data_dir_override.is_some())
            && !matches_default_library(data_dir)
        {
            // Explicit `--home` or `--data-dir` pointing at a different library
            // must not send notifications to a GUI serving the default library.
            Self::Disabled
        } else {
            Self::DefaultApp
        }
    }

    /// Sends `message` to a running Floret app without taking part in
    /// single-instance election. Returns `Ok(false)` when notifications are
    /// disabled or no app is listening.
    pub fn notify(&self, message: &InstanceMessage) -> CliResult<bool> {
        let result = match self {
            Self::Disabled => return Ok(false),
            Self::DefaultApp => notify_running_primary(floret_core::APP_ID, message),
            Self::CustomKey(key) => {
                notify_running_primary_with_key(key, message, DEFAULT_NOTIFY_TIMEOUT)
            }
        };
        Ok(result?)
    }
}

/// Everything a command needs once arguments are parsed.
pub struct Context {
    pub config_path: PathBuf,
    pub data_dir: PathBuf,
    pub default_note_color: NoteColor,
    pub store: FsNoteStore,
    pub notify_mode: NotifyMode,
}

/// The two ends of a link that a command names, and the library they are from.
pub struct LinkEnds {
    pub id: NoteId,
    pub target: NoteId,
    pub notes: Vec<Note>,
    /// Every note there is, also the ones that cannot be read right now.
    pub existing: HashSet<NoteId>,
}

impl Context {
    /// Resolves config and data folders the same way the GUI does, opens the
    /// store and prepares IPC notifications.
    pub fn open(
        home: Option<&Path>,
        data_dir_override: Option<&Path>,
        no_notify: bool,
        instance_key: Option<String>,
    ) -> CliResult<Self> {
        let dirs = match home {
            Some(root) => AppDirs::rooted_at(root),
            None => AppDirs::resolve()?,
        };
        let config_path = dirs.config_file();
        let (config, data_dir) = match data_dir_override {
            Some(dir) => {
                // An explicit `--data-dir` stays usable even if the user's
                // unrelated global config file is unreadable or damaged.
                let config = AppConfig::load(&config_path).unwrap_or_default();
                (config, dir.to_path_buf())
            }
            None => {
                let config = AppConfig::load(&config_path)?;
                let data_dir = config.effective_data_dir(&dirs);
                (config, data_dir)
            }
        };
        let store = FsNoteStore::open(&data_dir)?;
        let notify_mode =
            NotifyMode::resolve(home, data_dir_override, &data_dir, no_notify, instance_key);
        Ok(Self {
            config_path,
            data_dir,
            default_note_color: config.default_note_color,
            store,
            notify_mode,
        })
    }

    /// Notifies a running app after a disk write has already succeeded.
    /// IPC hiccups never turn a completed write into an error.
    pub fn notify_best_effort(&self, message: &InstanceMessage) -> bool {
        self.notify_mode.notify(message).unwrap_or(false)
    }

    /// Lists every note and resolves `query` (full UUID or unique prefix).
    /// A note that exists but cannot be read fails with the reason, never as
    /// "not found": an agent would take that for deleted and recreate it.
    pub fn resolve_note(&self, query: &str) -> CliResult<(NoteId, Vec<Note>)> {
        let listing = self.store.list_all()?;
        let id = resolve_note_id(query, listing.ids())?;
        Ok((id, listing.into_notes_with(&[id])?))
    }

    /// As [`Self::resolve_note`], for the two ends of a link.
    pub fn resolve_link(&self, query: &str, target_query: &str) -> CliResult<LinkEnds> {
        let listing = self.store.list_all()?;
        let id = resolve_note_id(query, listing.ids())?;
        let target = resolve_note_id(target_query, listing.ids())?;
        Ok(LinkEnds {
            id,
            target,
            existing: listing.ids().collect(),
            notes: listing.into_notes_with(&[id, target])?,
        })
    }
}

/// Reads the body requested by `source`, if any, enforcing the same size cap
/// as Markdown import.
pub fn read_body_source(source: &BodySource, stdin: &mut impl Read) -> CliResult<Option<String>> {
    if let Some(body) = &source.body {
        return Ok(Some(body.clone()));
    }
    if let Some(path) = &source.body_file {
        let bytes = read_bounded(path, "note body", MAX_IMPORT_BYTES)?;
        let text = String::from_utf8(bytes).map_err(|error| {
            CliError::invalid(format!("{} is not valid UTF-8: {error}", path.display()))
        })?;
        return Ok(Some(strip_bom(text)));
    }
    if source.stdin {
        return read_stdin_bounded(stdin).map(Some);
    }
    Ok(None)
}

/// Reads UTF-8 text from `stdin` up to [`MAX_IMPORT_BYTES`].
pub fn read_stdin_bounded(stdin: &mut impl Read) -> CliResult<String> {
    let mut bytes = Vec::new();
    let limit = MAX_IMPORT_BYTES + 1;
    stdin
        .take(limit)
        .read_to_end(&mut bytes)
        .map_err(|error| CliError::new(ErrorKind::Io, format!("failed to read stdin: {error}")))?;
    if bytes.len() as u64 > MAX_IMPORT_BYTES {
        return Err(CliError::invalid(format!(
            "stdin exceeds the {MAX_IMPORT_BYTES}-byte limit"
        )));
    }
    String::from_utf8(bytes)
        .map(strip_bom)
        .map_err(|error| CliError::invalid(format!("stdin is not valid UTF-8: {error}")))
}

/// Drops one leading byte-order mark, as reading a note file does. Keeping it
/// would make the same input differ from the stored body every time, and put
/// U+FEFF in the middle of a note on append.
fn strip_bom(mut text: String) -> String {
    if text.starts_with('\u{feff}') {
        text.remove(0);
    }
    text
}

fn matches_default_library(data_dir: &Path) -> bool {
    let Ok(default_dirs) = AppDirs::resolve() else {
        return false;
    };
    let default_config = AppConfig::load(&default_dirs.config_file()).unwrap_or_default();
    let default_data_dir = default_config.effective_data_dir(&default_dirs);
    same_path(data_dir, &default_data_dir)
}

fn same_path(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => a == b,
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn explicit_data_dir_ignores_a_damaged_config_file() {
        let home = tempfile::tempdir().expect("home");
        let data = tempfile::tempdir().expect("data");
        let config_dir = home.path().join("config");
        std::fs::create_dir_all(&config_dir).expect("mkdir");
        std::fs::write(config_dir.join("config.json"), "{ broken").expect("write");

        let ctx = Context::open(Some(home.path()), Some(data.path()), true, None)
            .expect("explicit data-dir succeeds");
        assert_eq!(ctx.data_dir, data.path());
        assert_eq!(
            ctx.default_note_color,
            AppConfig::default().default_note_color
        );
        assert_eq!(ctx.notify_mode, NotifyMode::Disabled);
    }

    #[test]
    fn home_uses_config_data_dir_override_and_default_color() {
        let home = tempfile::tempdir().expect("home");
        let custom_data = tempfile::tempdir().expect("custom");
        let dirs = AppDirs::rooted_at(home.path());
        let config = AppConfig {
            default_note_color: NoteColor::Blue,
            data_dir_override: Some(custom_data.path().to_path_buf()),
            ..AppConfig::default()
        };
        config.save(&dirs.config_file()).expect("save config");

        let ctx = Context::open(Some(home.path()), None, true, None).expect("open");
        assert_eq!(ctx.data_dir, custom_data.path());
        assert_eq!(ctx.default_note_color, NoteColor::Blue);
    }

    #[test]
    fn only_the_app_that_serves_the_library_is_notified() {
        let data = tempfile::tempdir().expect("data");
        let resolve = |pinned: bool, no_notify, key: Option<&str>| {
            NotifyMode::resolve(
                None,
                pinned.then_some(data.path()),
                data.path(),
                no_notify,
                key.map(str::to_owned),
            )
        };
        assert_eq!(resolve(false, false, None), NotifyMode::DefaultApp);
        assert_eq!(resolve(true, false, None), NotifyMode::Disabled);
        assert_eq!(
            resolve(true, false, Some("key")),
            NotifyMode::CustomKey("key".into())
        );
        assert_eq!(resolve(true, true, Some("key")), NotifyMode::Disabled);

        let ctx = Context::open(None, Some(data.path()), false, None).expect("open");
        assert_eq!(ctx.notify_mode, NotifyMode::Disabled);
    }

    #[test]
    fn read_body_source_handles_inline_file_and_stdin() {
        let mut empty = Cursor::new(Vec::<u8>::new());
        assert_eq!(
            read_body_source(
                &BodySource {
                    body: None,
                    body_file: None,
                    stdin: false,
                },
                &mut empty,
            )
            .expect("none"),
            None
        );

        let inline = read_body_source(
            &BodySource {
                body: Some("# Hello".into()),
                body_file: None,
                stdin: false,
            },
            &mut empty,
        )
        .expect("inline");
        assert_eq!(inline.as_deref(), Some("# Hello"));

        let mut input = Cursor::new(b"from stdin\n".to_vec());
        let from_stdin = read_body_source(
            &BodySource {
                body: None,
                body_file: None,
                stdin: true,
            },
            &mut input,
        )
        .expect("stdin");
        assert_eq!(from_stdin.as_deref(), Some("from stdin\n"));

        let dir = tempfile::tempdir().expect("dir");
        let file = dir.path().join("note.md");
        std::fs::write(&file, "from file").expect("write");
        let from_file = read_body_source(
            &BodySource {
                body: None,
                body_file: Some(file.clone()),
                stdin: false,
            },
            &mut empty,
        )
        .expect("file");
        assert_eq!(from_file.as_deref(), Some("from file"));

        std::fs::write(&file, "\u{feff}\u{feff}marked").expect("write");
        let marked = read_body_source(
            &BodySource {
                body: None,
                body_file: Some(file),
                stdin: false,
            },
            &mut empty,
        )
        .expect("file with a BOM");
        assert_eq!(marked.as_deref(), Some("\u{feff}marked"), "one BOM only");
        let mut input = Cursor::new("\u{feff}piped".as_bytes().to_vec());
        assert_eq!(read_stdin_bounded(&mut input).expect("stdin"), "piped");

        let bad_utf8 = dir.path().join("bad.bin");
        std::fs::write(&bad_utf8, [0xff, 0xfe]).expect("write");
        let err = read_body_source(
            &BodySource {
                body: None,
                body_file: Some(bad_utf8),
                stdin: false,
            },
            &mut empty,
        )
        .expect_err("invalid utf8");
        assert_eq!(err.kind, ErrorKind::InvalidInput);
    }
}
