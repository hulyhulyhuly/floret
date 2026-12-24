//! Persistence primitives: directory layout, crash-safe writes and the
//! [`NoteStore`] contract implemented by concrete backends.
//!
//! [`FsNoteStore`] is the production backend; its on-disk layout under the
//! data directory is:
//!
//! ```text
//! notes/<uuid>.md     Markdown body only, readable by any editor
//! meta/<uuid>.json    metadata sidecar (color, geometry, category, …)
//! images/<uuid>.<ext> pasted or imported images
//! history/<uuid>.jsonl earlier versions of the note's text
//! categories.json     category names, so empty categories persist
//! .seeded             marker: the first-run welcome note was handled
//! .floret.lock        cross-process advisory lock; never holds data
//! .floret-moved       marker: the library moved elsewhere (see below)
//! ```
//!
//! A folder holding [`MOVED_MARKER_FILE_NAME`] was left behind by
//! [`migrate_data_dir`]: every [`FsNoteStore`] operation on it fails with
//! [`CoreError::DataDirMoved`], so a process that opened the store before the
//! move (e.g. `floret-cli`) can never write into the abandoned copy.

mod fs_store;
mod history;
mod migrate;

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use serde::Serialize;
use serde_json::Value;

use crate::error::{CoreError, Result};
use crate::model::{Note, NoteId};

pub use fs_store::{
    FsNoteStore, NoteListing, UnreadableNote, WriterHold, is_safe_image_file_name, read_bounded,
};
pub use history::NoteVersion;
pub use migrate::migrate_data_dir;

/// Directory of note bodies, relative to the data directory.
pub const NOTES_DIR_NAME: &str = "notes";
/// Directory of metadata sidecars, relative to the data directory.
pub const META_DIR_NAME: &str = "meta";
/// Directory of note images, relative to the data directory. Notes refer to
/// images as `images/<file>`, relative to the data directory.
pub const IMAGES_DIR_NAME: &str = "images";
/// Directory of earlier note versions, relative to the data directory.
pub const HISTORY_DIR_NAME: &str = "history";
/// Category list, relative to the data directory.
pub const CATEGORIES_FILE_NAME: &str = "categories.json";
/// First-run marker, relative to the data directory.
pub const SEEDED_MARKER_FILE_NAME: &str = ".seeded";
/// Cross-process advisory lock file, relative to the data directory. It is
/// empty and never part of the library: migration neither copies it nor
/// counts it as data.
pub const LOCK_FILE_NAME: &str = ".floret.lock";
/// Marker left in a data directory whose library moved elsewhere, relative
/// to that directory; it holds the new location. Like the lock file it is
/// never part of the library: migration neither copies it nor counts it as
/// data, and removes it from a target that still has one.
pub const MOVED_MARKER_FILE_NAME: &str = ".floret-moved";
/// Environment variable that relocates every app folder (config, notes,
/// images) under one root; see [`AppDirs::resolve`].
pub const HOME_ENV: &str = "FLORET_HOME";
/// Image file extensions accepted for storage (lowercase).
pub const IMAGE_EXTENSIONS: [&str; 6] = ["png", "jpg", "jpeg", "webp", "gif", "svg"];
/// Largest image Floret stores or previews, in bytes. Far above any real
/// screenshot or photo, low enough that a stray paste or a hostile
/// reference cannot exhaust memory.
pub const MAX_IMAGE_BYTES: u64 = 50 * 1024 * 1024;
/// Largest Markdown/text file [`FsNoteStore::import_markdown_file`] reads.
pub const MAX_IMPORT_BYTES: u64 = 16 * 1024 * 1024;

/// Prefix and suffix of the temp files [`write_atomic`] creates; anything
/// matching both is an in-flight or crashed write, never user data.
pub(crate) const TEMP_FILE_PREFIX: &str = ".floret-";
pub(crate) const TEMP_FILE_SUFFIX: &str = ".tmp";

/// Resolved on-disk locations for configuration and user data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppDirs {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
}

impl AppDirs {
    /// The folders every Floret binary uses: everything under `$FLORET_HOME`
    /// ([`HOME_ENV`]) when it is set and non-empty, else
    /// [`Self::from_platform`].
    ///
    /// The GUI and `floret-cli` both resolve through here (and then through
    /// [`crate::config::AppConfig::effective_data_dir`]), so they always
    /// agree on where the library lives.
    pub fn resolve() -> Result<Self> {
        Self::resolve_with_home(std::env::var_os(HOME_ENV).as_deref())
    }

    /// [`Self::resolve`] with the value of `$FLORET_HOME` passed in, so the
    /// rule is testable without touching the process environment.
    pub fn resolve_with_home(home: Option<&OsStr>) -> Result<Self> {
        match home {
            Some(root) if !root.is_empty() => Ok(Self::rooted_at(root)),
            _ => Self::from_platform(),
        }
    }

    /// Platform-conventional locations:
    /// - Windows: `%APPDATA%\floret` for both config and data
    /// - macOS: `~/Library/Application Support/floret` for both
    /// - Linux: `$XDG_CONFIG_HOME/floret` and `$XDG_DATA_HOME/floret`
    pub fn from_platform() -> Result<Self> {
        let config = dirs::config_dir().ok_or(CoreError::MissingPlatformDir("config"))?;
        let data = dirs::data_dir().ok_or(CoreError::MissingPlatformDir("data"))?;
        Ok(Self {
            config_dir: config.join(crate::APP_ID),
            data_dir: data.join(crate::APP_ID),
        })
    }

    /// Everything under a single root; used by tests and portable installs.
    pub fn rooted_at(root: impl AsRef<Path>) -> Self {
        let root = root.as_ref();
        Self {
            config_dir: root.join("config"),
            data_dir: root.join("data"),
        }
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.json")
    }

    pub fn notes_dir(&self) -> PathBuf {
        self.data_dir.join(NOTES_DIR_NAME)
    }

    pub fn meta_dir(&self) -> PathBuf {
        self.data_dir.join(META_DIR_NAME)
    }

    pub fn images_dir(&self) -> PathBuf {
        self.data_dir.join(IMAGES_DIR_NAME)
    }

    pub fn categories_file(&self) -> PathBuf {
        self.data_dir.join(CATEGORIES_FILE_NAME)
    }
}

/// How a deletion should treat the underlying file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DeleteMode {
    /// Move to the OS trash / recycle bin so the user can recover it.
    #[default]
    Trash,
    Permanent,
}

/// Storage backend contract. Implementations must be safe to share across
/// the UI thread and background save tasks.
pub trait NoteStore: Send + Sync {
    /// All notes, ordered by id (i.e. creation time).
    fn list(&self) -> Result<Vec<Note>>;
    fn load(&self, id: NoteId) -> Result<Note>;
    /// Inserts or replaces the note with the same id.
    fn save(&self, note: &Note) -> Result<()>;
    fn delete(&self, id: NoteId, mode: DeleteMode) -> Result<()>;

    /// Notes matching `query` in `category`, in sidebar order; see
    /// [`crate::model::search_notes`] for the exact semantics. UIs that
    /// already hold the note list should call that function directly.
    fn search(&self, query: &str, category: Option<&str>) -> Result<Vec<Note>> {
        Ok(crate::model::search_notes(self.list()?, query, category))
    }
}

/// Volatile store for tests and previews. `DeleteMode` is irrelevant here.
#[derive(Debug, Default)]
pub struct InMemoryNoteStore {
    notes: RwLock<BTreeMap<NoteId, Note>>,
}

impl NoteStore for InMemoryNoteStore {
    fn list(&self) -> Result<Vec<Note>> {
        Ok(read_lock(&self.notes).values().cloned().collect())
    }

    fn load(&self, id: NoteId) -> Result<Note> {
        read_lock(&self.notes)
            .get(&id)
            .cloned()
            .ok_or(CoreError::NoteNotFound(id))
    }

    fn save(&self, note: &Note) -> Result<()> {
        write_lock(&self.notes).insert(note.id, note.clone());
        Ok(())
    }

    fn delete(&self, id: NoteId, _mode: DeleteMode) -> Result<()> {
        write_lock(&self.notes)
            .remove(&id)
            .map(drop)
            .ok_or(CoreError::NoteNotFound(id))
    }
}

// A poisoned lock only means another thread panicked mid-operation; every
// operation guarded by these locks leaves the protected state consistent (or
// is itself crash-safe on disk), so recovering the guard is sound.
pub(crate) fn read_lock<T>(lock: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    lock.read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(crate) fn write_lock<T>(lock: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    lock.write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// `bytes` without the UTF-8 byte-order mark some editors add, which a JSON
/// parser rejects.
pub(crate) fn strip_bom(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix("\u{feff}".as_bytes()).unwrap_or(bytes)
}

/// `value` as JSON to replace a file that now holds `existing`, with the fields
/// in there that this version of Floret does not know.
///
/// Several versions can share a library: a synced folder, an older
/// `floret-cli`, a downgrade. Each of them rewrites whole files, so an older one
/// would otherwise delete what a newer one stored in them.
///
/// `T` has to serialize every field, empty ones too: one it leaves out looks
/// unknown, and its old value would come back.
pub(crate) fn json_keeping_unknown_fields<T: Serialize>(
    value: &T,
    existing: Option<&[u8]>,
) -> serde_json::Result<Vec<u8>> {
    let mut json = serde_json::to_value(value)?;
    let adopted = existing
        .and_then(|bytes| serde_json::from_slice(strip_bom(bytes)).ok())
        .is_some_and(|existing| adopt_unknown_fields(&mut json, existing));
    if adopted {
        serde_json::to_vec_pretty(&json)
    } else {
        // Keeps the fields in their usual order, which a `Value` does not.
        serde_json::to_vec_pretty(value)
    }
}

/// Adds the fields only `source` has to `target`, in nested objects too.
/// Returns whether there were any.
fn adopt_unknown_fields(target: &mut Value, source: Value) -> bool {
    let (Value::Object(target), Value::Object(source)) = (target, source) else {
        return false;
    };
    let mut adopted = false;
    for (name, value) in source {
        if let Some(known) = target.get_mut(&name) {
            adopted |= adopt_unknown_fields(known, value);
        } else {
            target.insert(name, value);
            adopted = true;
        }
    }
    adopted
}

/// Writes `bytes` to `path` atomically: readers observe either the old or the
/// new content, never a torn file, even if the process dies mid-write.
///
/// The temp file lives in the destination directory so the final rename never
/// crosses filesystems. On Unix the directory is synced after the rename, so
/// the new directory entry (not just the file contents) survives a power
/// loss; Windows offers no portable way to sync a directory.
///
/// A new file is private to the user on Unix (mode `0600`, as notes should
/// be); replacing a file keeps the permissions it had, so a shared library
/// or an export over a public file stays readable to the same people.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir).map_err(|e| CoreError::io(dir, e))?;

    let mut tmp = tempfile::Builder::new()
        .prefix(TEMP_FILE_PREFIX)
        .suffix(TEMP_FILE_SUFFIX)
        .tempfile_in(dir)
        .map_err(|e| CoreError::io(dir, e))?;
    tmp.write_all(bytes)
        .map_err(|e| CoreError::io(tmp.path(), e))?;
    #[cfg(unix)]
    if let Ok(existing) = std::fs::metadata(path)
        && let Err(error) = tmp.as_file().set_permissions(existing.permissions())
    {
        tracing::debug!(path = %path.display(), %error, "could not keep file permissions");
    }
    tmp.as_file()
        .sync_all()
        .map_err(|e| CoreError::io(tmp.path(), e))?;
    tmp.persist(path)
        .map_err(|e| CoreError::io(path, e.error))?;
    sync_dir(dir);
    Ok(())
}

/// Flushes a directory's entries to disk (Unix only; a no-op elsewhere).
///
/// Best effort: the data itself is already durable and renamed into place,
/// and some filesystems (network mounts, FUSE) refuse to sync directories,
/// so a failure is logged rather than turned into a failed save.
fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    {
        if let Err(error) = std::fs::File::open(dir).and_then(|handle| handle.sync_all()) {
            tracing::debug!(dir = %dir.display(), %error, "could not sync directory");
        }
    }
    #[cfg(not(unix))]
    let _ = dir;
}

/// Removes a file according to `mode`.
pub fn remove_file(path: &Path, mode: DeleteMode) -> Result<()> {
    tracing::debug!(path = %path.display(), ?mode, "removing file");
    match mode {
        DeleteMode::Trash => trash::delete(path).map_err(|source| CoreError::Trash {
            path: path.to_owned(),
            source,
        }),
        DeleteMode::Permanent => std::fs::remove_file(path).map_err(|e| CoreError::io(path, e)),
    }
}

/// Whether `name` is a temp file left by [`write_atomic`].
pub(crate) fn is_temp_file_name(name: &str) -> bool {
    name.starts_with(TEMP_FILE_PREFIX) && name.ends_with(TEMP_FILE_SUFFIX)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn unknown_fields_are_kept_and_known_ones_replaced() {
        let existing = json!({
            "color": "blue",
            "size": { "width": 1, "unit": "cm" },
            "links": [{ "to": "x" }],
        });
        let value = json!({ "color": "pink", "size": { "width": 2 } });
        let kept = json_keeping_unknown_fields(&value, Some(existing.to_string().as_bytes()));
        assert_eq!(
            serde_json::from_slice::<Value>(&kept.expect("JSON")).expect("JSON"),
            json!({
                "color": "pink",
                "size": { "width": 2, "unit": "cm" },
                "links": [{ "to": "x" }],
            })
        );
    }

    #[test]
    fn without_unknown_fields_the_order_stays_the_usual_one() {
        #[derive(Serialize)]
        struct Unsorted {
            z: u8,
            a: u8,
        }
        let value = Unsorted { z: 1, a: 2 };
        let usual = serde_json::to_vec_pretty(&value).expect("JSON");
        for existing in [None, Some("{ not json"), Some("[1]"), Some(r#"{"a": 9}"#)] {
            let json = json_keeping_unknown_fields(&value, existing.map(str::as_bytes));
            assert_eq!(json.expect("JSON"), usual, "{existing:?}");
        }
    }

    #[test]
    fn in_memory_store_crud() {
        let store = InMemoryNoteStore::default();
        let mut note = Note::new("first");
        store.save(&note).expect("save");

        note.set_body("edited");
        store.save(&note).expect("update");
        assert_eq!(store.load(note.id).expect("load").body, "edited");
        assert_eq!(store.list().expect("list").len(), 1);

        store
            .delete(note.id, DeleteMode::Permanent)
            .expect("delete");
        assert!(matches!(
            store.load(note.id),
            Err(CoreError::NoteNotFound(id)) if id == note.id
        ));
        assert!(matches!(
            store.delete(note.id, DeleteMode::Permanent),
            Err(CoreError::NoteNotFound(_))
        ));
    }

    #[test]
    fn in_memory_store_searches_through_trait_default() {
        let store = InMemoryNoteStore::default();
        let mut pinned = Note::new("alpha pinned");
        pinned.pinned = true;
        let plain = Note::new("alpha plain");
        let other = Note::new("beta");
        for note in [&plain, &pinned, &other] {
            store.save(note).expect("save");
        }
        let found = store.search("ALPHA", None).expect("search");
        assert_eq!(
            found.iter().map(|n| n.id).collect::<Vec<_>>(),
            vec![pinned.id, plain.id]
        );
        assert_eq!(store.search("", None).expect("search").len(), 3);
    }

    #[test]
    fn write_atomic_creates_and_replaces() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("nested").join("file.json");

        write_atomic(&target, b"one").expect("first write");
        write_atomic(&target, b"two").expect("second write");

        assert_eq!(std::fs::read(&target).expect("read"), b"two");
        let leftovers = std::fs::read_dir(target.parent().expect("parent"))
            .expect("read_dir")
            .count();
        assert_eq!(leftovers, 1, "temp files must not be left behind");
    }

    #[cfg(unix)]
    #[test]
    fn write_atomic_keeps_the_permissions_of_a_replaced_file() {
        use std::os::unix::fs::PermissionsExt as _;

        let mode = |path: &Path| {
            std::fs::metadata(path)
                .expect("metadata")
                .permissions()
                .mode()
                & 0o777
        };
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("note.md");
        write_atomic(&target, b"new").expect("create");
        assert_eq!(mode(&target), 0o600, "new files are private");

        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o664)).expect("chmod");
        write_atomic(&target, b"replaced").expect("replace");
        assert_eq!(mode(&target), 0o664);
        assert_eq!(std::fs::read(&target).expect("read"), b"replaced");
    }

    #[test]
    fn permanent_remove_deletes_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("gone.md");
        std::fs::write(&target, "x").expect("write");

        remove_file(&target, DeleteMode::Permanent).expect("remove");
        assert!(!target.exists());
        assert!(
            remove_file(&target, DeleteMode::Permanent)
                .expect_err("already gone")
                .is_not_found()
        );
    }

    #[test]
    fn rooted_layout_is_stable() {
        let dirs = AppDirs::rooted_at("/tmp/floret-test");
        assert!(dirs.config_file().ends_with("config/config.json"));
        assert!(dirs.notes_dir().ends_with("data/notes"));
        assert!(dirs.meta_dir().ends_with("data/meta"));
        assert!(dirs.images_dir().ends_with("data/images"));
        assert!(dirs.categories_file().ends_with("data/categories.json"));
    }

    #[test]
    fn home_override_roots_every_folder() {
        let root = std::env::temp_dir().join("floret-home-test");
        assert_eq!(
            AppDirs::resolve_with_home(Some(root.as_os_str())).expect("rooted"),
            AppDirs::rooted_at(&root)
        );
        // Unset and empty both mean "use the platform folders"; where those
        // are cannot be pinned here, only that the override is not used.
        for home in [None, Some(OsStr::new(""))] {
            if let Ok(dirs) = AppDirs::resolve_with_home(home) {
                assert_ne!(dirs, AppDirs::rooted_at(""));
                assert!(dirs.data_dir.ends_with(crate::APP_ID));
            }
        }
    }

    #[test]
    fn temp_file_names_are_recognized() {
        assert!(is_temp_file_name(".floret-abc123.tmp"));
        assert!(!is_temp_file_name("floret-abc.tmp"));
        assert!(!is_temp_file_name(".floret-abc.md"));
        assert!(
            !is_temp_file_name(LOCK_FILE_NAME),
            "the lock file is never swept"
        );
    }

    #[test]
    fn image_prefix_matches_markdown_extraction() {
        // `markdown::extract_local_images` and `FsNoteStore` agree on the
        // `images/` prefix through this constant.
        let refs = crate::markdown::extract_local_images("![x](images/a.png)");
        assert_eq!(refs, vec![format!("{IMAGES_DIR_NAME}/a.png")]);
    }
}
