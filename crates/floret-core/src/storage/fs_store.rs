//! Local-first filesystem note store.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::{File, TryLockError};
use std::io::{ErrorKind, Read as _};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Mutex, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, Instant, SystemTime};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    CATEGORIES_FILE_NAME, DeleteMode, HISTORY_DIR_NAME, IMAGE_EXTENSIONS, IMAGES_DIR_NAME,
    LOCK_FILE_NAME, MAX_IMAGE_BYTES, MAX_IMPORT_BYTES, META_DIR_NAME, MOVED_MARKER_FILE_NAME,
    NOTES_DIR_NAME, NoteStore, NoteVersion, SEEDED_MARKER_FILE_NAME, history, is_temp_file_name,
    json_keeping_unknown_fields, read_lock, remove_file, strip_bom, write_atomic, write_lock,
};
use crate::error::{CoreError, Result};
use crate::i18n::{Locale, TextKey};
use crate::links::{self, NoteLink};
use crate::model::{CategoryName, MIN_EDIT_STEP, Note, NoteColor, NoteGeometry, NoteId, NoteKind};

/// Version written into every metadata sidecar, for future migrations.
const META_SCHEMA_VERSION: u32 = 1;
/// Temp files older than this are leftovers of a crashed write, never an
/// in-flight one, and are removed when the store is opened.
const STALE_TEMP_FILE_AGE: Duration = Duration::from_secs(60 * 60);
/// File extensions accepted by [`FsNoteStore::import_markdown_file`].
const IMPORT_EXTENSIONS: [&str; 3] = ["md", "markdown", "txt"];
/// How long an operation waits for another process to release the data
/// folder lock before failing with [`CoreError::DataDirLocked`]. Operations
/// hold it for milliseconds; only a stopped or hung process holds it longer,
/// and the GUI (which calls the store on its main thread) must not freeze
/// behind one.
const DATA_DIR_LOCK_TIMEOUT: Duration = Duration::from_secs(10);

/// Contents of `meta/<uuid>.json`: everything about a note except its body.
///
/// Every field is optional on disk so that a partially written or
/// hand-edited sidecar still loads; gaps are filled from the note file.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct NoteMeta {
    schema_version: u32,
    id: Option<NoteId>,
    kind: NoteKind,
    color: NoteColor,
    geometry: NoteGeometry,
    always_on_top: bool,
    category: String,
    pinned: bool,
    tile_open: bool,
    shaded: bool,
    title_override: Option<String>,
    #[serde(deserialize_with = "links::deserialize_leniently")]
    links: Vec<NoteLink>,
    created_at: Option<DateTime<Utc>>,
    updated_at: Option<DateTime<Utc>>,
    /// [`body_hash`] of the body `updated_at` belongs to. A different body on
    /// disk was written by something other than Floret, which did not update
    /// this file. Absent in sidecars written before the field existed.
    body_hash: Option<String>,
}

impl NoteMeta {
    /// Parses a sidecar, ignoring (with a warning) fields that do not fit: a
    /// typo in one hand-edited field, or a color a newer version added, must
    /// not cost the note its category, pin and title. An error means the file
    /// is not a JSON object at all.
    fn parse(path: &Path, bytes: &[u8]) -> serde_json::Result<Self> {
        let bytes = strip_bom(bytes);
        let strict_error = match serde_json::from_slice(bytes) {
            Ok(meta) => return Ok(meta),
            Err(error) => error,
        };
        let mut fields: serde_json::Map<String, serde_json::Value> = serde_json::from_slice(bytes)?;
        // Every field has a default, so an object holding just one of them
        // parses exactly if that one is valid.
        fields.retain(|name, value| {
            let single = serde_json::json!({ name.as_str(): value });
            serde_json::from_value::<Self>(single)
                .inspect_err(|error| {
                    tracing::warn!(path = %path.display(), field = %name, %error, "ignoring invalid note metadata field");
                })
                .is_ok()
        });
        serde_json::from_value(fields.into()).map_err(|_| strict_error)
    }

    fn from_note(note: &Note, category: &str) -> Self {
        Self {
            schema_version: META_SCHEMA_VERSION,
            id: Some(note.id),
            kind: note.kind,
            color: note.color,
            geometry: note.geometry.sanitized(),
            always_on_top: note.always_on_top,
            category: category.to_owned(),
            pinned: note.pinned,
            tile_open: note.tile_open,
            shaded: note.shaded,
            title_override: note.title_override.clone(),
            links: note.links.clone(),
            created_at: Some(note.created_at),
            updated_at: Some(note.updated_at),
            body_hash: Some(body_hash(&note.body)),
        }
    }

    /// When the content of a note with this sidecar and `body` last changed.
    ///
    /// An external edit replaces the note file but not `updated_at` here. The
    /// file time stands in for it, so the edit counts for sorting and,
    /// above all, for `--if-unmodified-since`: trusting the stale timestamp
    /// would let a conditional write overwrite an edit it was meant to
    /// detect. Sync tools restore old file times, hence at least one step
    /// past the stored timestamp.
    fn content_updated_at(&self, body: &str, file_modified: DateTime<Utc>) -> DateTime<Utc> {
        let Some(stored) = self.updated_at else {
            return file_modified;
        };
        let edited_outside = self
            .body_hash
            .as_ref()
            .is_some_and(|hash| *hash != body_hash(body));
        if edited_outside {
            file_modified.max(stored + MIN_EDIT_STEP)
        } else {
            stored
        }
    }

    /// The stored category if it is valid, else uncategorized. Invalid names
    /// can only come from hand edits; dropping them keeps the invariant that
    /// every loaded category can be saved back.
    fn valid_category(&self, id: NoteId) -> Option<CategoryName> {
        if self.category.trim().is_empty() {
            return None;
        }
        match CategoryName::new(&self.category) {
            Ok(name) => Some(name),
            Err(_) => {
                tracing::warn!(%id, category = %self.category, "ignoring invalid stored category");
                None
            }
        }
    }
}

/// A note whose file exists but could not be loaded, e.g. because another
/// program saved it in a different encoding or keeps it locked.
#[derive(Debug)]
pub struct UnreadableNote {
    pub id: NoteId,
    pub error: CoreError,
}

/// Every note of a store; see [`FsNoteStore::list_all`].
#[derive(Debug, Default)]
pub struct NoteListing {
    /// The notes that loaded, ordered by id.
    pub notes: Vec<Note>,
    /// The ones that did not. They exist: treating them as deleted would
    /// close their windows and drop unsaved text.
    pub unreadable: Vec<UnreadableNote>,
}

impl NoteListing {
    /// The ids of every existing note, readable or not.
    pub fn ids(&self) -> impl Iterator<Item = NoteId> + '_ {
        let unreadable = self.unreadable.iter().map(|note| note.id);
        self.notes.iter().map(|note| note.id).chain(unreadable)
    }

    /// The readable notes, or why one of `ids` could not be read if it is among
    /// the others.
    pub fn into_notes_with(self, ids: &[NoteId]) -> Result<Vec<Note>> {
        match self
            .unreadable
            .into_iter()
            .find(|note| ids.contains(&note.id))
        {
            Some(note) => Err(note.error),
            None => Ok(self.notes),
        }
    }
}

/// Production [`NoteStore`]: plain Markdown files plus JSON sidecars under a
/// data directory (layout in the [module docs](super)).
///
/// All mutations are atomic per file ([`write_atomic`]) and serialized, so
/// readers never see a body without its sidecar and read-modify-write cycles
/// (categories, image clean-up, [`Self::update_note`]) cannot interleave:
///
/// - within the process by an `RwLock` (readers share, writers exclude);
/// - across processes (the GUI and `floret-cli`, or two stores on one
///   folder) by an advisory lock on `<data dir>/.floret.lock`: shared for
///   reads, exclusive for writes, always taken *after* the `RwLock` and
///   released before it. No operation takes it twice, so it cannot
///   deadlock; a holder that never lets go makes operations fail with
///   [`CoreError::DataDirLocked`] after [`DATA_DIR_LOCK_TIMEOUT`] instead
///   of hanging.
///
/// Reading is self-healing: a note file without a sidecar, or with an
/// unreadable one, loads with metadata synthesized from file times, and
/// stray files in the notes directory are skipped with a warning. A note
/// edited by another program loads with that edit's time as `updated_at`.
#[derive(Debug)]
pub struct FsNoteStore {
    root: PathBuf,
    lock: RwLock<()>,
    dir_lock: DataDirLockFile,
    /// Lowercase names of images written through this instance. They are
    /// never garbage-collected by it, because the note that references a
    /// just-pasted image may not have been saved yet. Updated only while
    /// `lock` is held (read side), so the image clean-up, which holds the
    /// write side, sees every image that exists on disk in this set.
    session_images: Mutex<HashSet<String>>,
    /// See [`Self::with_history_interval`].
    history_interval: Duration,
    /// The text this instance last wrote to each note, to recognize its own
    /// consecutive saves. Updated only while `lock` is held for writing.
    own_edits: Mutex<HashMap<NoteId, OwnEdit>>,
}

/// One note's run of consecutive saves by one store.
#[derive(Debug)]
struct OwnEdit {
    /// [`body_hash`] of the text last written.
    body_hash: String,
    /// When a replaced text was last kept as a version.
    kept_at: Instant,
}

impl FsNoteStore {
    /// Opens (creating if needed) the store rooted at `data_dir` and removes
    /// temp files left behind by crashed writes.
    pub fn open(data_dir: impl Into<PathBuf>) -> Result<Self> {
        let root: PathBuf = data_dir.into();
        let store = Self {
            dir_lock: DataDirLockFile::new(root.join(LOCK_FILE_NAME)),
            root,
            lock: RwLock::new(()),
            session_images: Mutex::default(),
            history_interval: Duration::ZERO,
            own_edits: Mutex::default(),
        };
        let dirs = [
            store.root.clone(),
            store.notes_dir(),
            store.meta_dir(),
            store.images_dir(),
        ];
        for dir in &dirs {
            std::fs::create_dir_all(dir).map_err(|e| CoreError::io(dir, e))?;
        }
        for dir in &dirs {
            sweep_stale_temp_files(dir);
        }
        Ok(store)
    }

    /// Keeps at most one version per `interval` out of a run of saves by this
    /// store: an editor that saves while the user types would otherwise fill
    /// the history with half-typed words. Text written by anyone else (another
    /// process, an earlier run) is always kept when it is replaced. By default
    /// every edit keeps the text it replaces.
    #[must_use]
    pub fn with_history_interval(mut self, interval: Duration) -> Self {
        self.history_interval = interval;
        self
    }

    pub fn data_dir(&self) -> &Path {
        &self.root
    }

    pub fn notes_dir(&self) -> PathBuf {
        self.root.join(NOTES_DIR_NAME)
    }

    pub fn meta_dir(&self) -> PathBuf {
        self.root.join(META_DIR_NAME)
    }

    pub fn images_dir(&self) -> PathBuf {
        self.root.join(IMAGES_DIR_NAME)
    }

    /// Earlier versions of notes; created when the first one is kept.
    pub fn history_dir(&self) -> PathBuf {
        self.root.join(HISTORY_DIR_NAME)
    }

    fn history_path(&self, id: NoteId) -> PathBuf {
        self.history_dir().join(format!("{id}.jsonl"))
    }

    /// Path of a note's Markdown file (it may not exist).
    pub fn note_path(&self, id: NoteId) -> PathBuf {
        self.notes_dir().join(format!("{id}.md"))
    }

    fn meta_path(&self, id: NoteId) -> PathBuf {
        self.meta_dir().join(format!("{id}.json"))
    }

    fn corrupt_meta_path(&self, id: NoteId) -> PathBuf {
        self.meta_dir().join(format!("{id}.json.corrupt"))
    }

    fn categories_file(&self) -> PathBuf {
        self.root.join(CATEGORIES_FILE_NAME)
    }

    fn seeded_marker(&self) -> PathBuf {
        self.root.join(SEEDED_MARKER_FILE_NAME)
    }

    fn moved_marker(&self) -> PathBuf {
        self.root.join(MOVED_MARKER_FILE_NAME)
    }

    fn ensure_not_moved(&self) -> Result<()> {
        let marker = self.moved_marker();
        match std::fs::read_to_string(&marker) {
            Ok(to) => Err(CoreError::DataDirMoved {
                from: self.root.clone(),
                to: PathBuf::from(to.trim_end()),
            }),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(CoreError::io(&marker, e)),
        }
    }

    /// Holds the shared cross-process lock on this data folder so readers can
    /// still copy or inspect it while every writer in any other process waits
    /// (and fails with [`CoreError::DataDirLocked`] after
    /// [`DATA_DIR_LOCK_TIMEOUT`]) until the hold is dropped or marked moved.
    pub fn hold_off_writers(&self) -> Result<WriterHold> {
        let dir = self.dir_lock.acquire(LockMode::Shared)?;
        self.ensure_not_moved()?;
        Ok(WriterHold {
            _dir: dir,
            root: self.root.clone(),
        })
    }

    /// Whether a write would go ahead at once. `false` while another process
    /// keeps writers out, when every write waits [`DATA_DIR_LOCK_TIMEOUT`]:
    /// a caller that must not block for that long, such as a UI thread
    /// retrying in the background, asks first. Only a hint, since the answer
    /// may be outdated by the time the caller acts on it.
    pub fn accepts_writes(&self) -> bool {
        self.dir_lock.is_free()
    }

    /// Guards a read: the in-process read lock, then the shared
    /// cross-process lock.
    fn read_guard(&self) -> Result<StoreGuard<RwLockReadGuard<'_, ()>>> {
        let local = read_lock(&self.lock);
        let dir = self.dir_lock.acquire(LockMode::Shared)?;
        self.ensure_not_moved()?;
        Ok(StoreGuard {
            _dir: dir,
            _local: local,
        })
    }

    /// Guards a mutation: the in-process write lock, then the exclusive
    /// cross-process lock.
    fn write_guard(&self) -> Result<StoreGuard<RwLockWriteGuard<'_, ()>>> {
        let local = write_lock(&self.lock);
        let dir = self.dir_lock.acquire(LockMode::Exclusive)?;
        self.ensure_not_moved()?;
        Ok(StoreGuard {
            _dir: dir,
            _local: local,
        })
    }

    // ----- Reading -----------------------------------------------------

    /// Every note, with the ones that exist but could not be read kept apart
    /// instead of left out as in [`NoteStore::list`].
    pub fn list_all(&self) -> Result<NoteListing> {
        let _guard = self.read_guard()?;
        let mut listing = NoteListing::default();
        for id in self.note_ids_unlocked()? {
            match self.load_unlocked(id) {
                Ok(note) => listing.notes.push(note),
                // Deleted by another program since the directory was read.
                Err(CoreError::NoteNotFound(_)) => {}
                Err(error) => {
                    tracing::warn!(%id, %error, "skipping unreadable note");
                    listing.unreadable.push(UnreadableNote { id, error });
                }
            }
        }
        Ok(listing)
    }

    // ----- Atomic updates ----------------------------------------------

    /// Loads note `id`, lets `change` edit it and saves the result, all
    /// under one exclusive lock: no other thread or process can write in
    /// between, so `change` may check a precondition (e.g. `updated_at` for
    /// optimistic concurrency) and rely on it.
    ///
    /// `change` returns whether it changed anything; only then is the note
    /// written (validated like [`NoteStore::save`]). An error from `change`
    /// aborts without writing. Returns the note as now stored and whether it
    /// was written.
    ///
    /// `change` must not call back into this store: its in-process `RwLock`
    /// is not reentrant.
    pub fn update_note<E: From<CoreError>>(
        &self,
        id: NoteId,
        change: impl FnOnce(&mut Note) -> std::result::Result<bool, E>,
    ) -> std::result::Result<(Note, bool), E> {
        let _guard = self.write_guard()?;
        let stored = self.load_unlocked(id)?;
        let mut note = stored.clone();
        if !change(&mut note)? {
            return Ok((stored, false));
        }
        let category = normalize_category(&note.category)?;
        self.write_note_unlocked(&note, category.as_ref())?;
        // What a later `load` returns (trimmed category, sanitized geometry).
        Ok((self.load_unlocked(id)?, true))
    }

    /// Loads note `id`, runs `check` on it and removes it under one exclusive
    /// lock. If `check` returns an error, the note is left untouched.
    ///
    /// `check` must not call back into this store: its in-process `RwLock` is
    /// not reentrant.
    pub fn delete_if<E: From<CoreError>>(
        &self,
        id: NoteId,
        mode: DeleteMode,
        check: impl FnOnce(&Note) -> std::result::Result<(), E>,
    ) -> std::result::Result<(), E> {
        let _guard = self.write_guard()?;
        let stored = self.load_unlocked(id)?;
        check(&stored)?;
        self.delete_unlocked(id, mode)?;
        Ok(())
    }

    // ----- History -----------------------------------------------------

    /// The texts note `id` had before, newest first. The current text is not
    /// among them. Edits made by other programs leave no version of the text
    /// they replaced, since Floret only sees the result.
    pub fn versions(&self, id: NoteId) -> Result<Vec<NoteVersion>> {
        let _guard = self.read_guard()?;
        self.ensure_note_exists_unlocked(id)?;
        let mut versions = history::read(&self.history_path(id))?;
        versions.reverse();
        Ok(versions)
    }

    /// Gives note `id` the text of its version from `saved_at`. Returns the
    /// note as stored and whether that changed it. The text this replaces is
    /// always kept, so restoring can be taken back the same way.
    ///
    /// `check` runs on the stored note first; if it returns an error, the
    /// note is left untouched. Like that of [`Self::delete_if`], it must not
    /// call back into this store.
    pub fn restore_version<E: From<CoreError>>(
        &self,
        id: NoteId,
        saved_at: DateTime<Utc>,
        check: impl FnOnce(&Note) -> std::result::Result<(), E>,
    ) -> std::result::Result<(Note, bool), E> {
        let _guard = self.write_guard()?;
        let mut note = self.load_unlocked(id)?;
        check(&note)?;
        let version = history::read(&self.history_path(id))?
            .into_iter()
            .find(|version| version.saved_at == saved_at)
            .ok_or(CoreError::VersionNotFound { id, saved_at })?;
        if note.body == version.body {
            return Ok((note, false));
        }
        lock_mutex(&self.own_edits).remove(&id);
        note.set_body(version.body);
        let category = normalize_category(&note.category)?;
        self.write_note_unlocked(&note, category.as_ref())?;
        Ok((self.load_unlocked(id)?, true))
    }

    fn ensure_note_exists_unlocked(&self, id: NoteId) -> Result<()> {
        let path = self.note_path(id);
        match path.try_exists() {
            Ok(true) => Ok(()),
            Ok(false) => Err(CoreError::NoteNotFound(id)),
            Err(e) => Err(CoreError::io(&path, e)),
        }
    }

    // ----- Categories --------------------------------------------------

    /// Every category: the ones in `categories.json` (creation order) followed
    /// by any other category still used by a note (sorted), so a category
    /// never disappears while notes are filed under it.
    pub fn list_categories(&self) -> Result<Vec<CategoryName>> {
        let _guard = self.read_guard()?;
        self.categories_unlocked()
    }

    /// Creates an empty category and returns its normalized name.
    pub fn create_category(&self, name: &str) -> Result<CategoryName> {
        let name = CategoryName::new(name)?;
        let _guard = self.write_guard()?;
        if self.categories_unlocked()?.contains(&name) {
            return Err(CoreError::CategoryExists(name.into_string()));
        }
        let mut names = self.read_category_file_unlocked()?;
        names.push(name.clone());
        self.write_category_file_unlocked(&names)?;
        Ok(name)
    }

    /// Renames a category, moving its notes along, and returns how many notes
    /// moved. The category keeps its position in the list. Renaming onto an
    /// existing category is refused rather than silently merging.
    pub fn rename_category(&self, old: &str, new: &str) -> Result<usize> {
        let new = CategoryName::new(new)?;
        let old = old.trim();
        let _guard = self.write_guard()?;
        let all = self.categories_unlocked()?;
        if !all.iter().any(|name| name.as_str() == old) {
            return Err(CoreError::CategoryNotFound(old.to_owned()));
        }
        if old == new.as_str() {
            return Ok(0);
        }
        if all.contains(&new) {
            return Err(CoreError::CategoryExists(new.into_string()));
        }

        // Notes first: if the process dies here, both names are listed and
        // no note is lost; the category file is fixed up last. A failed
        // write puts the notes back, so the rename can be tried again.
        let moved = self.recategorize_unlocked(old, new.as_str())?;
        let mut names = self.read_category_file_unlocked()?;
        match names.iter().position(|name| name.as_str() == old) {
            Some(index) => names[index] = new,
            None => names.push(new),
        }
        self.write_category_file_unlocked(&names)?;
        Ok(moved)
    }

    /// Deletes a category. Its notes are never deleted: they become
    /// uncategorized. Returns how many notes moved.
    pub fn delete_category(&self, name: &str) -> Result<usize> {
        let name = name.trim();
        let _guard = self.write_guard()?;
        if !self
            .categories_unlocked()?
            .iter()
            .any(|existing| existing.as_str() == name)
        {
            return Err(CoreError::CategoryNotFound(name.to_owned()));
        }
        let moved = self.recategorize_unlocked(name, "")?;
        let mut names = self.read_category_file_unlocked()?;
        names.retain(|existing| existing.as_str() != name);
        self.write_category_file_unlocked(&names)?;
        Ok(moved)
    }

    // ----- Import / export ---------------------------------------------

    /// Imports a `.md`, `.markdown` or `.txt` file as a new note in
    /// `category` (`""` for uncategorized). The content is kept verbatim
    /// apart from a UTF-8 byte-order mark. If the content yields no title,
    /// the file name becomes the title override. Files over
    /// [`MAX_IMPORT_BYTES`] fail with [`CoreError::TooLarge`].
    pub fn import_markdown_file(&self, path: &Path, category: &str) -> Result<Note> {
        let supported = path.extension().and_then(OsStr::to_str).is_some_and(|ext| {
            IMPORT_EXTENSIONS
                .iter()
                .any(|known| known.eq_ignore_ascii_case(ext))
        });
        if !supported {
            return Err(CoreError::UnsupportedImportFile(path.to_owned()));
        }
        let category = normalize_category(category)?;
        let bytes = read_bounded(path, "imported file", MAX_IMPORT_BYTES)?;
        let mut note = Note::new(decode_body(path, bytes)?);
        note.category = category
            .as_ref()
            .map(|name| name.as_str().to_owned())
            .unwrap_or_default();
        if note.title().is_none() {
            note.title_override = path
                .file_stem()
                .map(|stem| stem.to_string_lossy().trim().to_owned())
                .filter(|stem| !stem.is_empty());
        }

        let _guard = self.write_guard()?;
        self.write_note_unlocked(&note, category.as_ref())?;
        Ok(note)
    }

    /// Writes the note's Markdown body, and nothing else, to `dest`
    /// atomically.
    pub fn export_markdown_file(&self, id: NoteId, dest: &Path) -> Result<()> {
        let body = {
            let _guard = self.read_guard()?;
            self.read_body_unlocked(id)?
        };
        write_atomic(dest, body.as_bytes())
    }

    // ----- Images ------------------------------------------------------

    /// Stores image bytes under a fresh name and returns the Markdown-ready
    /// relative path `images/<uuid>.<ext>`. `ext` may have a leading dot and
    /// any case but must be one of [`IMAGE_EXTENSIONS`]; images over
    /// [`MAX_IMAGE_BYTES`] fail with [`CoreError::TooLarge`].
    pub fn save_image_bytes(&self, bytes: &[u8], ext: &str) -> Result<String> {
        let ext = normalize_image_extension(ext)?;
        if bytes.is_empty() {
            return Err(CoreError::EmptyImage);
        }
        check_size("image", bytes.len() as u64, MAX_IMAGE_BYTES)?;
        let file_name = format!("{}.{ext}", Uuid::now_v7());
        // The read lock excludes `clean_unused_images_with` (write lock) for
        // the whole protect-then-write sequence: the clean-up either finishes
        // before this image exists, or starts after it is protected. Pastes
        // still run concurrently with each other and with readers.
        let _guard = self.read_guard()?;
        lock_mutex(&self.session_images).insert(file_name.to_lowercase());
        write_atomic(&self.images_dir().join(&file_name), bytes)?;
        Ok(format!("{IMAGES_DIR_NAME}/{file_name}"))
    }

    /// Resolves a note's image reference (`images/<file>`, optionally with
    /// `./`, `?query`, `#fragment` or percent-encoding) to a path inside the
    /// images directory.
    ///
    /// Anything that could escape that directory — other directories, `..`,
    /// absolute paths, drive or stream syntax, reserved device names, or a
    /// symlink pointing elsewhere — fails with [`CoreError::PathTraversal`];
    /// non-image extensions fail with [`CoreError::InvalidImageExtension`].
    /// The file itself need not exist.
    pub fn resolve_image_path(&self, rel_path: &str) -> Result<PathBuf> {
        let traversal = || CoreError::PathTraversal(PathBuf::from(rel_path));

        let mut path = rel_path.trim();
        while let Some(rest) = path.strip_prefix("./") {
            path = rest;
        }
        let path = path.split(['?', '#']).next().unwrap_or_default();
        let prefix = format!("{IMAGES_DIR_NAME}/");
        let head = path.get(..prefix.len()).ok_or_else(traversal)?;
        if !head.eq_ignore_ascii_case(&prefix) {
            return Err(traversal());
        }
        let file = percent_decode(&path[prefix.len()..]);
        if !is_plain_file_name(&file) {
            return Err(traversal());
        }
        let ext = Path::new(file.as_ref())
            .extension()
            .and_then(OsStr::to_str)
            .unwrap_or_default();
        normalize_image_extension(ext)?;

        let images_dir = self.images_dir();
        let full = images_dir.join(file.as_ref());
        if let (Ok(real), Ok(base)) = (full.canonicalize(), images_dir.canonicalize())
            && !real.starts_with(&base)
        {
            return Err(traversal());
        }
        Ok(full)
    }

    /// Moves images no note references to the OS trash; see
    /// [`FsNoteStore::clean_unused_images_with`].
    pub fn clean_unused_images(&self) -> Result<usize> {
        self.clean_unused_images_with(DeleteMode::Trash)
    }

    /// Removes image files in the images directory that neither a Markdown
    /// file in the notes directory nor an earlier version of a note
    /// references, and returns how many were removed.
    ///
    /// The clean-up errs on the side of keeping files: references match
    /// case-insensitively and with or without percent-encoding, links and
    /// reference definitions count, images saved by this store instance are
    /// kept (their note may be unsaved), only files with image extensions
    /// are touched, and an unreadable note (an I/O error or text that is not
    /// UTF-8) aborts the whole run. Callers should flush pending saves first.
    ///
    /// The write lock is held from the reference scan to the last deletion,
    /// which also blocks [`Self::save_image_bytes`]: an image pasted during
    /// the run waits for it, so it can never be deleted between being
    /// written and being protected.
    pub fn clean_unused_images_with(&self, mode: DeleteMode) -> Result<usize> {
        let _guard = self.write_guard()?;
        let referenced = self.referenced_images_unlocked()?;
        let protected = lock_mutex(&self.session_images).clone();

        let dir = self.images_dir();
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(CoreError::io(&dir, e)),
        };
        let mut removed = 0;
        for entry in entries {
            let entry = entry.map_err(|e| CoreError::io(&dir, e))?;
            let path = entry.path();
            let Some(name) = entry.file_name().to_str().map(str::to_lowercase) else {
                continue;
            };
            if !path.is_file() || image_extension(&name).is_none() {
                continue;
            }
            if referenced.contains(&name) || protected.contains(&name) {
                continue;
            }
            match remove_file(&path, mode) {
                Ok(()) => removed += 1,
                Err(error) => {
                    tracing::warn!(path = %path.display(), %error, "could not remove unused image");
                }
            }
        }
        tracing::info!(removed, "cleaned unused images");
        Ok(removed)
    }

    // ----- First run ---------------------------------------------------

    /// Creates the localized welcome note on first run: only when the store
    /// has no notes and has never been seeded. The `.seeded` marker is
    /// written either way, so deleting every note later never brings the
    /// welcome note back.
    pub fn seed_welcome_note_if_empty(&self, locale: Locale) -> Result<Option<Note>> {
        let _guard = self.write_guard()?;
        let marker = self.seeded_marker();
        if marker.try_exists().map_err(|e| CoreError::io(&marker, e))? {
            return Ok(None);
        }
        let seeded = if self.note_ids_unlocked()?.is_empty() {
            let note = Note::new(locale.tr(TextKey::WelcomeNoteBody));
            self.write_note_unlocked(&note, None)?;
            Some(note)
        } else {
            None
        };
        // Written after the note: a crash in between leaves a note behind,
        // which by itself prevents a second welcome note.
        let stamp = format!("{}\n", Utc::now().to_rfc3339());
        write_atomic(&marker, stamp.as_bytes())?;
        Ok(seeded)
    }

    // ----- Internals (callers hold a `read_guard` or `write_guard`) ------

    /// Ids of well-formed note files, sorted. Anything else in the notes
    /// directory is skipped with a warning.
    fn note_ids_unlocked(&self) -> Result<Vec<NoteId>> {
        let dir = self.notes_dir();
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(CoreError::io(&dir, e)),
        };
        let mut ids = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| CoreError::io(&dir, e))?;
            let path = entry.path();
            let name = entry.file_name();
            match note_id_from_file_name(&name) {
                Some(id) if path.is_file() => ids.push(id),
                _ if name.to_str().is_some_and(is_temp_file_name) => {
                    tracing::warn!(path = %path.display(), "ignoring leftover temporary file");
                }
                _ => {
                    tracing::warn!(path = %path.display(), "ignoring unexpected entry in notes directory");
                }
            }
        }
        ids.sort_unstable();
        Ok(ids)
    }

    fn read_body_unlocked(&self, id: NoteId) -> Result<String> {
        let path = self.note_path(id);
        match std::fs::read(&path) {
            Ok(bytes) => decode_body(&path, bytes),
            Err(e) if e.kind() == ErrorKind::NotFound => Err(CoreError::NoteNotFound(id)),
            Err(e) => Err(CoreError::io(&path, e)),
        }
    }

    /// The sidecar, or `None` if it is missing or not valid JSON (logged).
    /// Other I/O errors propagate, so a transient failure never leads to
    /// metadata being replaced by defaults on the next save.
    fn read_meta_unlocked(&self, id: NoteId) -> Result<Option<NoteMeta>> {
        let path = self.meta_path(id);
        match std::fs::read(&path) {
            Ok(bytes) => match NoteMeta::parse(&path, &bytes) {
                Ok(meta) => Ok(Some(meta)),
                Err(error) => {
                    tracing::warn!(path = %path.display(), %error, "unreadable note metadata, using defaults");
                    Ok(None)
                }
            },
            Err(e) if e.kind() == ErrorKind::NotFound => {
                tracing::info!(%id, "note has no metadata sidecar, synthesizing it");
                Ok(None)
            }
            Err(e) => Err(CoreError::io(&path, e)),
        }
    }

    fn load_unlocked(&self, id: NoteId) -> Result<Note> {
        let body = self.read_body_unlocked(id)?;
        let meta = self.read_meta_unlocked(id)?;
        let times = FileTimes::of(&self.note_path(id));
        let meta = meta.unwrap_or_default();
        if meta.id.is_some_and(|stored| stored != id) {
            tracing::warn!(%id, stored = ?meta.id, "sidecar id does not match file name; using the file name");
        }
        let category = meta.valid_category(id);
        let updated_at = meta.content_updated_at(&body, times.modified);
        Ok(Note {
            id,
            body,
            kind: meta.kind,
            color: meta.color,
            geometry: meta.geometry.sanitized(),
            always_on_top: meta.always_on_top,
            category: category.map(CategoryName::into_string).unwrap_or_default(),
            pinned: meta.pinned,
            tile_open: meta.tile_open,
            shaded: meta.shaded,
            title_override: meta.title_override,
            links: links::sanitized(meta.links, id),
            created_at: meta.created_at.unwrap_or(times.created),
            updated_at,
        })
    }

    fn write_note_unlocked(&self, note: &Note, category: Option<&CategoryName>) -> Result<()> {
        // Body first: if the process dies before the sidecar is written the
        // note still loads (with synthesized metadata) instead of leaving an
        // orphaned sidecar and a lost body.
        self.write_body_unlocked(note.id, &note.body)?;
        let meta = NoteMeta::from_note(note, category.map_or("", CategoryName::as_str));
        self.write_meta_unlocked(note.id, &meta)?;
        if let Some(category) = category {
            let mut names = self.read_category_file_unlocked()?;
            if !names.contains(category) {
                names.push(category.clone());
                self.write_category_file_unlocked(&names)?;
            }
        }
        Ok(())
    }

    /// Writes the body unless the file already has exactly this text (which
    /// avoids churn for sync tools when only metadata changed), keeping the
    /// text it replaces as a version.
    fn write_body_unlocked(&self, id: NoteId, body: &str) -> Result<()> {
        let path = self.note_path(id);
        let previous = std::fs::read(&path).ok();
        if previous.as_deref() == Some(body.as_bytes()) {
            return Ok(());
        }
        // A new note replaces nothing, and an undecodable file is never
        // overwritten: loading it before the edit fails.
        if let Some(previous) = previous.and_then(|bytes| decode_body(&path, bytes).ok()) {
            self.keep_version_unlocked(id, &previous, body);
        }
        write_atomic(&path, body.as_bytes())
    }

    /// Keeps `previous`, which `next` is about to replace, unless it is blank
    /// or just a step in a run of this store's own saves. Best effort: a note
    /// must not become uneditable because its history cannot be written.
    fn keep_version_unlocked(&self, id: NoteId, previous: &str, next: &str) {
        let mut own_edits = lock_mutex(&self.own_edits);
        let run = own_edits
            .remove(&id)
            .filter(|edit| edit.body_hash == body_hash(previous));
        let kept_at = match run {
            Some(edit) if edit.kept_at.elapsed() < self.history_interval => edit.kept_at,
            _ => {
                if !previous.trim().is_empty() {
                    let saved_at = FileTimes::of(&self.note_path(id)).modified;
                    let path = self.history_path(id);
                    if let Err(error) = history::append(&path, previous, saved_at) {
                        tracing::warn!(%id, %error, "could not keep the previous version of a note");
                    }
                }
                Instant::now()
            }
        };
        own_edits.insert(
            id,
            OwnEdit {
                body_hash: body_hash(next),
                kept_at,
            },
        );
    }

    fn write_meta_unlocked(&self, id: NoteId, meta: &NoteMeta) -> Result<()> {
        let path = self.meta_path(id);
        let existing = std::fs::read(&path).ok();
        let json = json_keeping_unknown_fields(meta, existing.as_deref())
            .map_err(|e| CoreError::json(&path, e))?;
        if let Some(existing) = existing {
            if existing == json {
                return Ok(());
            }
            if !existing.is_empty() && NoteMeta::parse(&path, &existing).is_err() {
                self.set_aside_corrupt_meta(id, &existing);
            }
        }
        write_atomic(&path, &json)
    }

    /// Copies a sidecar that is not even a JSON object (say, a hand edit that
    /// lost a brace) to `<uuid>.json.corrupt` before it is overwritten with
    /// synthesized metadata, so the user can still recover it. Best effort:
    /// saving the note matters more.
    fn set_aside_corrupt_meta(&self, id: NoteId, bytes: &[u8]) {
        let aside = self.corrupt_meta_path(id);
        match write_atomic(&aside, bytes) {
            Ok(()) => {
                tracing::warn!(path = %aside.display(), "kept a copy of unreadable note metadata");
            }
            Err(error) => {
                tracing::warn!(path = %aside.display(), %error, "could not keep unreadable note metadata");
            }
        }
    }

    /// Sidecars of existing notes (missing or unreadable ones are skipped).
    fn metas_unlocked(&self) -> Result<Vec<(NoteId, NoteMeta)>> {
        let mut metas = Vec::new();
        for id in self.note_ids_unlocked()? {
            if let Some(meta) = self.read_meta_unlocked(id)? {
                metas.push((id, meta));
            }
        }
        Ok(metas)
    }

    /// Moves every note in category `from` to `to`, or none if a sidecar
    /// cannot be written. `updated_at` is left alone: filing a note elsewhere
    /// is not an edit of its content.
    fn recategorize_unlocked(&self, from: &str, to: &str) -> Result<usize> {
        let mut moved: Vec<(NoteId, NoteMeta)> = Vec::new();
        for (id, mut meta) in self.metas_unlocked()? {
            let Some(category) = meta.valid_category(id).filter(|name| name.as_str() == from)
            else {
                continue;
            };
            meta.schema_version = META_SCHEMA_VERSION;
            meta.id = Some(id);
            meta.category = to.to_owned();
            if let Err(error) = self.write_meta_unlocked(id, &meta) {
                for (id, mut meta) in moved {
                    meta.category = category.as_str().to_owned();
                    if let Err(error) = self.write_meta_unlocked(id, &meta) {
                        tracing::warn!(%id, %error, "could not move a note back to its category");
                    }
                }
                return Err(error);
            }
            moved.push((id, meta));
        }
        Ok(moved.len())
    }

    fn categories_unlocked(&self) -> Result<Vec<CategoryName>> {
        let mut names = self.read_category_file_unlocked()?;
        let mut used: Vec<CategoryName> = self
            .metas_unlocked()?
            .iter()
            .filter_map(|(id, meta)| meta.valid_category(*id))
            .filter(|name| !names.contains(name))
            .collect();
        used.sort();
        used.dedup();
        names.extend(used);
        Ok(names)
    }

    /// Valid, de-duplicated names from `categories.json`. A missing file is
    /// an empty list; a corrupt one is logged and treated as empty, since
    /// every category that still has notes is recovered from the sidecars.
    fn read_category_file_unlocked(&self) -> Result<Vec<CategoryName>> {
        let path = self.categories_file();
        let raw: Vec<String> = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(strip_bom(&bytes)).unwrap_or_else(|error| {
                tracing::warn!(path = %path.display(), %error, "unreadable category list, rebuilding it");
                Vec::new()
            }),
            Err(e) if e.kind() == ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(CoreError::io(&path, e)),
        };
        let mut names: Vec<CategoryName> = Vec::with_capacity(raw.len());
        for name in raw {
            match CategoryName::new(&name) {
                Ok(name) if !names.contains(&name) => names.push(name),
                Ok(_) => {}
                Err(_) => {
                    tracing::warn!(category = %name, "ignoring invalid category in category list");
                }
            }
        }
        Ok(names)
    }

    fn write_category_file_unlocked(&self, names: &[CategoryName]) -> Result<()> {
        let path = self.categories_file();
        let json = serde_json::to_vec_pretty(names).map_err(|e| CoreError::json(&path, e))?;
        write_atomic(&path, &json)
    }

    fn delete_unlocked(&self, id: NoteId, mode: DeleteMode) -> Result<()> {
        let note_path = self.note_path(id);
        let meta_path = self.meta_path(id);
        let exists = note_path
            .try_exists()
            .map_err(|e| CoreError::io(&note_path, e))?;
        if !exists {
            if let Err(error) = remove_if_exists(&meta_path) {
                tracing::warn!(path = %meta_path.display(), %error, "could not remove orphaned sidecar");
            }
            return Err(CoreError::NoteNotFound(id));
        }
        remove_file(&note_path, mode)?;
        // The history goes with the note: whoever deletes a text for good
        // must not find older copies of it later.
        for path in [meta_path, self.corrupt_meta_path(id), self.history_path(id)] {
            if let Err(error) = remove_if_exists(&path) {
                tracing::warn!(path = %path.display(), %error, "note deleted but a file belonging to it could not be removed");
            }
        }
        lock_mutex(&self.own_edits).remove(&id);
        Ok(())
    }

    /// Lowercase image file names referenced by any Markdown file in the
    /// notes directory (well-formed note or not) or by an earlier version of
    /// a note, in raw and percent-decoded form.
    fn referenced_images_unlocked(&self) -> Result<HashSet<String>> {
        let dir = self.notes_dir();
        let mut referenced = HashSet::new();
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(referenced),
            Err(e) => return Err(CoreError::io(&dir, e)),
        };
        for entry in entries {
            let path = entry.map_err(|e| CoreError::io(&dir, e))?.path();
            let is_markdown = path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("md"));
            if !is_markdown || !path.is_file() {
                continue;
            }
            let bytes = std::fs::read(&path).map_err(|e| CoreError::io(&path, e))?;
            // Not lossily: in a file another program saved as UTF-16, no
            // reference would be recognized and its images would be removed.
            let body = decode_body(&path, bytes)?;
            add_referenced_images(&body, &mut referenced);
        }
        // A version that is restored needs its images back as well.
        for id in self.note_ids_unlocked()? {
            for version in history::read(&self.history_path(id))? {
                add_referenced_images(&version.body, &mut referenced);
            }
        }
        Ok(referenced)
    }
}

fn add_referenced_images(body: &str, referenced: &mut HashSet<String>) {
    for image in crate::markdown::extract_local_images(body) {
        let file = &image[IMAGES_DIR_NAME.len() + 1..];
        referenced.insert(file.to_lowercase());
        referenced.insert(percent_decode(file).to_lowercase());
    }
}

impl NoteStore for FsNoteStore {
    /// All readable notes ordered by id. A note that fails to load is
    /// skipped with a warning so one damaged file cannot hide all others;
    /// [`FsNoteStore::list_all`] tells those from deleted ones.
    fn list(&self) -> Result<Vec<Note>> {
        Ok(self.list_all()?.notes)
    }

    fn load(&self, id: NoteId) -> Result<Note> {
        let _guard = self.read_guard()?;
        self.load_unlocked(id)
    }

    /// Persists the note. A non-empty category must be a valid
    /// [`CategoryName`]; it is stored trimmed and added to the category
    /// list if new. Unchanged files are not rewritten.
    fn save(&self, note: &Note) -> Result<()> {
        let category = normalize_category(&note.category)?;
        let _guard = self.write_guard()?;
        self.write_note_unlocked(note, category.as_ref())
    }

    /// Removes the note file according to `mode`, and its sidecar and history
    /// permanently (a note restored from the trash self-heals without them).
    fn delete(&self, id: NoteId, mode: DeleteMode) -> Result<()> {
        let _guard = self.write_guard()?;
        self.delete_unlocked(id, mode)
    }
}

/// Shared cross-process hold acquired before copying a data folder elsewhere;
/// see [`FsNoteStore::hold_off_writers`].
#[derive(Debug)]
pub struct WriterHold {
    _dir: DataDirLock,
    root: PathBuf,
}

impl WriterHold {
    /// Marks the source folder as moved to `to` before releasing the hold.
    /// Writers that were waiting on the hold then fail with
    /// [`CoreError::DataDirMoved`] instead of writing where nobody reads.
    pub fn mark_moved(self, to: &Path) -> Result<()> {
        let marker = self.root.join(MOVED_MARKER_FILE_NAME);
        write_atomic(&marker, to.display().to_string().as_bytes())
    }
}

/// Both locks of one store operation. Fields drop in declaration order, so
/// the cross-process lock is released before the in-process guard: the
/// reverse of the order they were taken in.
struct StoreGuard<G> {
    _dir: DataDirLock,
    _local: G,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LockMode {
    Shared,
    Exclusive,
}

/// The data folder's cross-process lock file ([`LOCK_FILE_NAME`]).
///
/// Every operation opens its own handle. Advisory locks belong to an open
/// file description (`flock`) or a handle (`LockFileEx`), and std leaves
/// re-locking one handle unspecified: threads sharing a handle would release
/// each other's shared locks. Exclusion between threads is the `RwLock`'s
/// job; this lock only orders this process against others.
#[derive(Debug)]
struct DataDirLockFile {
    path: PathBuf,
    timeout: Duration,
    /// Whether the "running without a cross-process lock" warning was
    /// logged, so a filesystem without lock support does not flood the log.
    degraded_warned: AtomicBool,
}

impl DataDirLockFile {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            timeout: DATA_DIR_LOCK_TIMEOUT,
            degraded_warned: AtomicBool::new(false),
        }
    }

    /// Takes the lock in `mode`, waiting at most `self.timeout` for another
    /// process to release a conflicting one.
    ///
    /// The uncontended case is a single non-blocking attempt. Otherwise a
    /// helper thread makes the blocking call, so the wait is queued and
    /// woken by the kernel (polling would starve behind a process running
    /// operations back to back) yet still bounded: on timeout the caller
    /// gets [`CoreError::DataDirLocked`] and the helper releases the lock
    /// as soon as it gets it.
    ///
    /// Where the lock file cannot be opened or the filesystem cannot lock
    /// (some network mounts), the operation runs unlocked after one warning:
    /// that is how every operation ran before this lock existed, and a
    /// library must stay usable there.
    fn acquire(&self, mode: LockMode) -> Result<DataDirLock> {
        let Some(file) = self.open() else {
            return Ok(DataDirLock(None));
        };
        let attempt = match mode {
            LockMode::Shared => file.try_lock_shared(),
            LockMode::Exclusive => file.try_lock(),
        };
        match attempt {
            Ok(()) => return Ok(DataDirLock(Some(file))),
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(error)) => {
                self.warn_degraded(&error);
                return Ok(DataDirLock(None));
            }
        }

        let (sender, receiver) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("floret-data-lock".to_owned())
            .spawn(move || {
                let locked = match mode {
                    LockMode::Shared => file.lock_shared(),
                    LockMode::Exclusive => file.lock(),
                };
                // Wrapped first, so a lock nobody receives any more (the
                // caller timed out) is unlocked when the message is dropped,
                // here or in the channel.
                let _ = sender.send(locked.map(|()| DataDirLock(Some(file))));
            })
            .map_err(|e| CoreError::io(&self.path, e))?;
        match receiver.recv_timeout(self.timeout) {
            Ok(Ok(lock)) => Ok(lock),
            Ok(Err(error)) => {
                self.warn_degraded(&error);
                Ok(DataDirLock(None))
            }
            Err(RecvTimeoutError::Timeout) => Err(CoreError::DataDirLocked(
                self.path.parent().unwrap_or(&self.path).to_owned(),
            )),
            Err(RecvTimeoutError::Disconnected) => Err(CoreError::io(
                &self.path,
                std::io::Error::other("the data folder lock helper thread failed"),
            )),
        }
    }

    /// Whether [`Self::acquire`] would take the exclusive lock without
    /// waiting (also true where locking does not work at all).
    fn is_free(&self) -> bool {
        let Some(file) = self.open() else {
            return true;
        };
        match file.try_lock() {
            // Released again right away.
            Ok(()) => drop(DataDirLock(Some(file))),
            Err(TryLockError::WouldBlock) => return false,
            Err(TryLockError::Error(_)) => {}
        }
        true
    }

    /// A fresh handle on the lock file, created if missing. A read-only
    /// library (no permission to create or write it) falls back to a
    /// read-only handle, which locks just as well.
    fn open(&self) -> Option<File> {
        let writable = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&self.path);
        match writable.or_else(|_| File::open(&self.path)) {
            Ok(file) => Some(file),
            Err(error) => {
                self.warn_degraded(&error);
                None
            }
        }
    }

    fn warn_degraded(&self, error: &std::io::Error) {
        if !self.degraded_warned.swap(true, Ordering::Relaxed) {
            tracing::warn!(
                path = %self.path.display(),
                %error,
                "cannot lock the data folder; other Floret processes are not kept out"
            );
        }
    }
}

/// A held cross-process lock (or `None` when running unlocked; see
/// [`DataDirLockFile::acquire`]).
#[derive(Debug)]
struct DataDirLock(Option<File>);

impl Drop for DataDirLock {
    fn drop(&mut self) {
        // Closing the handle releases the lock too, but Windows may do that
        // lazily; unlocking explicitly lets a waiting process in at once.
        if let Some(file) = &self.0
            && let Err(error) = file.unlock()
        {
            tracing::debug!(%error, "could not release the data folder lock");
        }
    }
}

/// Creation and modification times of a file, for synthesized metadata.
struct FileTimes {
    created: DateTime<Utc>,
    modified: DateTime<Utc>,
}

impl FileTimes {
    fn of(path: &Path) -> Self {
        let metadata = std::fs::metadata(path).ok();
        let modified = metadata
            .as_ref()
            .and_then(|m| m.modified().ok())
            .map_or_else(Utc::now, DateTime::<Utc>::from);
        // Not every platform/filesystem records a creation time.
        let created = metadata
            .as_ref()
            .and_then(|m| m.created().ok())
            .map_or(modified, DateTime::<Utc>::from)
            .min(modified);
        Self { created, modified }
    }
}

fn lock_mutex<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `None` for uncategorized (empty or blank), else the validated name.
fn normalize_category(raw: &str) -> Result<Option<CategoryName>> {
    if raw.trim().is_empty() {
        Ok(None)
    } else {
        CategoryName::new(raw).map(Some)
    }
}

/// Fingerprint of a note body (64-bit FNV-1a, in hex) to notice edits made
/// by other programs. It is stored on disk, so it must never change between
/// versions; std's hashers do not promise that. It is no security feature.
fn body_hash(body: &str) -> String {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let hash = body.bytes().fold(OFFSET_BASIS, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(PRIME)
    });
    format!("{hash:016x}")
}

/// UTF-8 text without a leading byte-order mark (editors such as Notepad
/// add one). Invalid UTF-8 is an error rather than lossily replaced, so the
/// original bytes are never overwritten with replacement characters.
fn decode_body(path: &Path, bytes: Vec<u8>) -> Result<String> {
    let mut text = String::from_utf8(bytes)
        .map_err(|e| CoreError::io(path, std::io::Error::new(ErrorKind::InvalidData, e)))?;
    if text.starts_with('\u{feff}') {
        text.drain(..'\u{feff}'.len_utf8());
    }
    Ok(text)
}

/// Only the canonical lowercase, hyphenated UUID maps back to the same file
/// name, so other spellings are not treated as notes.
fn note_id_from_file_name(name: &OsStr) -> Option<NoteId> {
    let stem = name.to_str()?.strip_suffix(".md")?;
    let id: NoteId = stem.parse().ok()?;
    (id.to_string() == stem).then_some(id)
}

fn remove_if_exists(path: &Path) -> Result<bool> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(CoreError::io(path, e)),
    }
}

fn sweep_stale_temp_files(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        if !entry.file_name().to_str().is_some_and(is_temp_file_name) {
            continue;
        }
        let stale = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age >= STALE_TEMP_FILE_AGE);
        if !stale {
            continue;
        }
        let path = entry.path();
        match std::fs::remove_file(&path) {
            Ok(()) => tracing::info!(path = %path.display(), "removed stale temporary file"),
            Err(error) => {
                tracing::warn!(path = %path.display(), %error, "could not remove stale temporary file");
            }
        }
    }
}

fn normalize_image_extension(ext: &str) -> Result<&'static str> {
    let trimmed = ext.trim().trim_start_matches('.');
    IMAGE_EXTENSIONS
        .iter()
        .copied()
        .find(|known| known.eq_ignore_ascii_case(trimmed))
        .ok_or_else(|| CoreError::InvalidImageExtension(ext.to_owned()))
}

fn image_extension(file_name: &str) -> Option<&'static str> {
    let ext = Path::new(file_name).extension()?.to_str()?;
    normalize_image_extension(ext).ok()
}

/// Whether `name` (already percent-decoded) is something Floret may load as
/// a note image when joined onto the images directory: a single plain file
/// name — no separators, `..`, drive or stream syntax, control characters or
/// Windows device names — with one of the [`IMAGE_EXTENSIONS`].
///
/// This is the one rule both [`FsNoteStore::resolve_image_path`] and the
/// preview's image loader apply, so they cannot drift apart.
pub fn is_safe_image_file_name(name: &str) -> bool {
    is_plain_file_name(name) && image_extension(name).is_some()
}

fn check_size(what: &'static str, size: u64, limit: u64) -> Result<()> {
    if size > limit {
        Err(CoreError::TooLarge { what, size, limit })
    } else {
        Ok(())
    }
}

/// Reads at most `limit` bytes of `path`, failing with
/// [`CoreError::TooLarge`] beyond that. The cap applies to the bytes actually
/// read, not just the reported size, so files that grow while being read and
/// endless devices (`/dev/zero`, which reports size 0) are bounded too.
pub fn read_bounded(path: &Path, what: &'static str, limit: u64) -> Result<Vec<u8>> {
    let file = std::fs::File::open(path).map_err(|e| CoreError::io(path, e))?;
    let reported = file.metadata().map_err(|e| CoreError::io(path, e))?.len();
    check_size(what, reported, limit)?;
    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| CoreError::io(path, e))?;
    check_size(what, bytes.len() as u64, limit)?;
    Ok(bytes)
}

/// A single, ordinary file name that is safe to join onto a directory on
/// every supported platform.
fn is_plain_file_name(name: &str) -> bool {
    let single_component = matches!(
        Path::new(name).components().collect::<Vec<_>>().as_slice(),
        [Component::Normal(_)]
    );
    single_component
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', ':'])
        && !name.chars().any(char::is_control)
        && !is_windows_reserved_name(name)
}

/// `CON`, `NUL`, `COM1`, … (with any extension) name devices on Windows.
fn is_windows_reserved_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    let numbered = |prefix: &str| {
        stem.len() == 4
            && stem
                .get(..3)
                .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
            && stem.as_bytes()[3].is_ascii_digit()
    };
    ["CON", "PRN", "AUX", "NUL"]
        .iter()
        .any(|reserved| stem.eq_ignore_ascii_case(reserved))
        || numbered("COM")
        || numbered("LPT")
}

/// Decodes `%XX` escapes; input that does not decode to UTF-8 is returned
/// unchanged.
fn percent_decode(input: &str) -> Cow<'_, str> {
    if !input.contains('%') {
        return Cow::Borrowed(input);
    }
    let hex = |byte: Option<&u8>| byte.and_then(|b| char::from(*b).to_digit(16));
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let (Some(high), Some(low)) = (hex(bytes.get(i + 1)), hex(bytes.get(i + 2)))
            && let Ok(byte) = u8::try_from(high * 16 + low)
        {
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_or(Cow::Borrowed(input), Cow::Owned)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Instant;

    use chrono::TimeZone;
    use tempfile::TempDir;

    use super::*;

    fn store() -> (TempDir, FsNoteStore) {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = FsNoteStore::open(dir.path().join("data")).expect("open");
        (dir, store)
    }

    fn note_in(body: &str, category: &str) -> Note {
        let mut note = Note::new(body);
        note.category = category.to_owned();
        note
    }

    fn set_mtime(path: &Path, time: SystemTime) {
        std::fs::File::options()
            .write(true)
            .open(path)
            .expect("open for mtime")
            .set_modified(time)
            .expect("set mtime");
    }

    fn category_names(store: &FsNoteStore) -> Vec<String> {
        store
            .list_categories()
            .expect("categories")
            .into_iter()
            .map(CategoryName::into_string)
            .collect()
    }

    #[test]
    fn store_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<FsNoteStore>();
    }

    #[test]
    fn open_creates_layout() {
        let (_dir, store) = store();
        assert!(store.notes_dir().is_dir());
        assert!(store.meta_dir().is_dir());
        assert!(store.images_dir().is_dir());
        assert!(store.list().expect("list").is_empty());
    }

    #[test]
    fn save_and_load_round_trip_every_field() {
        let (_dir, store) = store();
        let mut note = Note::new("# Title\r\n\r\n中文 body 🌸\r\n");
        note.kind = NoteKind::Tile;
        note.color = NoteColor::Purple;
        note.geometry = NoteGeometry {
            x: -10.5,
            y: 20.0,
            width: 400.0,
            height: 300.0,
        };
        note.always_on_top = true;
        note.category = "Work".into();
        note.pinned = true;
        note.tile_open = true;
        note.shaded = true;
        note.title_override = Some("Custom".into());
        note.link_to(NoteId::new(), Some("next")).expect("link");
        note.link_to(NoteId::new(), None).expect("link");
        store.save(&note).expect("save");

        assert_eq!(store.load(note.id).expect("load"), note);
        assert_eq!(store.list().expect("list"), vec![note]);
    }

    #[test]
    fn body_file_is_pure_markdown_and_sidecar_has_no_body() {
        let (_dir, store) = store();
        let note = note_in("# Pure\n\nbody text", "Ideas");
        store.save(&note).expect("save");

        let md = std::fs::read_to_string(store.note_path(note.id)).expect("md");
        assert_eq!(md, note.body);

        let meta: serde_json::Value =
            serde_json::from_slice(&std::fs::read(store.meta_path(note.id)).expect("meta"))
                .expect("json");
        let keys: Vec<&str> = meta
            .as_object()
            .expect("object")
            .keys()
            .map(String::as_str)
            .collect();
        for key in [
            "id",
            "kind",
            "color",
            "geometry",
            "always_on_top",
            "category",
            "pinned",
            "tile_open",
            "shaded",
            "title_override",
            "created_at",
            "updated_at",
            "body_hash",
        ] {
            assert!(keys.contains(&key), "sidecar lacks {key}");
        }
        assert!(
            !keys.contains(&"body"),
            "sidecar must not duplicate the body"
        );
        assert_eq!(meta["schema_version"], META_SCHEMA_VERSION);
    }

    #[test]
    fn list_is_ordered_by_id_and_skips_junk() {
        let (_dir, store) = store();
        let first = Note::new("first");
        let second = Note::new("second");
        store.save(&second).expect("save");
        store.save(&first).expect("save");

        let notes = store.notes_dir();
        std::fs::write(notes.join("readme.txt"), "not a note").expect("txt");
        std::fs::write(notes.join("todo.md"), "not a uuid").expect("md");
        std::fs::write(notes.join(".floret-abc.tmp"), "partial").expect("tmp");
        let upper = NoteId::new().to_string().to_uppercase();
        std::fs::write(notes.join(format!("{upper}.md")), "non-canonical").expect("upper");
        std::fs::create_dir(notes.join(format!("{}.md", NoteId::new()))).expect("dir");
        std::fs::write(store.meta_path(NoteId::new()), "{}").expect("orphan meta");

        let ids: Vec<NoteId> = store.list().expect("list").iter().map(|n| n.id).collect();
        assert_eq!(ids, vec![first.id, second.id]);
    }

    #[test]
    fn note_without_sidecar_self_heals_from_file_times() {
        let (_dir, store) = store();
        let id = NoteId::new();
        let path = store.note_path(id);
        std::fs::write(&path, "\u{feff}# Hand written\n\n- [ ] item").expect("write");
        let mtime = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        set_mtime(&path, mtime);

        let note = store.load(id).expect("load");
        assert_eq!(note.id, id);
        assert_eq!(note.body, "# Hand written\n\n- [ ] item", "BOM stripped");
        assert_eq!(note.color, NoteColor::default());
        assert_eq!(note.category, "");
        assert_eq!(note.updated_at, DateTime::<Utc>::from(mtime));
        assert!(note.created_at <= note.updated_at);
        assert_eq!(store.list().expect("list"), vec![note]);
    }

    #[test]
    fn corrupt_or_foreign_sidecars_fall_back_gracefully() {
        let (_dir, store) = store();
        let corrupt = Note::new("corrupt meta");
        store.save(&corrupt).expect("save");
        std::fs::write(store.meta_path(corrupt.id), "{ not json").expect("corrupt");

        let foreign = Note::new("foreign meta");
        store.save(&foreign).expect("save");
        let other_id = NoteId::new();
        std::fs::write(
            store.meta_path(foreign.id),
            format!(
                r#"{{"id":"{other_id}","color":"blue","category":"a/b","geometry":{{"width":-5}},"created_at":"2024-01-02T03:04:05Z"}}"#
            ),
        )
        .expect("foreign");

        let loaded_corrupt = store.load(corrupt.id).expect("corrupt loads");
        assert_eq!(loaded_corrupt.body, "corrupt meta");
        assert_eq!(loaded_corrupt.color, NoteColor::default());

        let loaded_foreign = store.load(foreign.id).expect("foreign loads");
        assert_eq!(
            loaded_foreign.id, foreign.id,
            "file name wins over sidecar id"
        );
        assert_eq!(loaded_foreign.color, NoteColor::Blue);
        assert_eq!(loaded_foreign.category, "", "invalid category dropped");
        assert_eq!(loaded_foreign.geometry, NoteGeometry::default());
        assert_eq!(
            loaded_foreign.created_at,
            Utc.with_ymd_and_hms(2024, 1, 2, 3, 4, 5)
                .single()
                .expect("date")
        );
        // A self-healed note can always be saved back.
        store.save(&loaded_foreign).expect("save healed note");
    }

    #[test]
    fn one_invalid_sidecar_field_does_not_cost_the_others() {
        let (_dir, store) = store();
        let mut note = note_in("body", "Work");
        note.pinned = true;
        note.color = NoteColor::Blue;
        note.title_override = Some("Kept".into());
        store.save(&note).expect("save");

        let path = store.meta_path(note.id);
        let json = std::fs::read_to_string(&path).expect("read");
        // A color of a newer version, a hand-edit typo and a BOM.
        let edited = json
            .replace(r#""color": "blue""#, r#""color": "plaid""#)
            .replace(r#""shaded": false"#, r#""shaded": "no""#);
        assert_ne!(edited, json);
        std::fs::write(&path, format!("\u{feff}{edited}")).expect("write");

        let expected = Note {
            color: NoteColor::default(),
            ..note.clone()
        };
        assert_eq!(store.load(note.id).expect("load"), expected);

        // ...and writing the note again makes nothing worse.
        store
            .update_note(note.id, |note| {
                note.always_on_top = true;
                Ok::<_, CoreError>(true)
            })
            .expect("update");
        let reloaded = store.load(note.id).expect("reload");
        assert_eq!(reloaded.category, "Work");
        assert!(reloaded.pinned && reloaded.always_on_top);
        assert_eq!(reloaded.title_override.as_deref(), Some("Kept"));
        assert_eq!(reloaded.created_at, note.created_at);
        assert!(!store.corrupt_meta_path(note.id).exists());
    }

    #[test]
    fn a_link_that_makes_no_sense_does_not_cost_the_others() {
        let (_dir, store) = store();
        let note = note_in("text", "Ideas");
        store.save(&note).expect("save");
        let target = NoteId::new();
        let links = serde_json::json!([
            { "target": "not an id" },
            { "target": target, "label": "next" },
            { "target": note.id },
            "text",
        ]);
        std::fs::write(
            store.meta_path(note.id),
            serde_json::json!({ "category": "Ideas", "links": links }).to_string(),
        )
        .expect("write");

        let loaded = store.load(note.id).expect("load");
        assert_eq!(loaded.category, "Ideas");
        assert_eq!(loaded.links.len(), 1);
        assert_eq!(loaded.links[0].target, target);
        assert_eq!(loaded.links[0].label.as_deref(), Some("next"));
    }

    #[test]
    fn metadata_of_a_newer_version_survives_every_kind_of_edit() {
        let (_dir, store) = store();
        let note = note_in("body", "Work");
        store.save(&note).expect("save");
        let path = store.meta_path(note.id);
        let read = || -> serde_json::Value {
            serde_json::from_slice(&std::fs::read(&path).expect("read")).expect("JSON")
        };
        let reminders = serde_json::json!([{ "at": "2030-01-01T09:00:00Z" }]);
        let mut newer = read();
        newer["reminders"] = reminders.clone();
        newer["geometry"]["screen"] = 2.into();
        std::fs::write(&path, newer.to_string()).expect("write");

        store
            .update_note(note.id, |note| {
                note.pinned = true;
                note.set_body("edited");
                Ok::<_, CoreError>(true)
            })
            .expect("update");
        store.rename_category("Work", "Play").expect("rename");
        store
            .save(&store.load(note.id).expect("load"))
            .expect("save");

        let json = read();
        assert_eq!(json["reminders"], reminders);
        assert_eq!(json["geometry"]["screen"], 2);
        assert_eq!(json["pinned"], true);
        assert_eq!(json["category"], "Play");
    }

    #[test]
    fn category_list_with_a_bom_keeps_empty_categories() {
        let (_dir, store) = store();
        store.create_category("Empty").expect("create");
        let path = store.categories_file();
        let json = std::fs::read_to_string(&path).expect("read");
        std::fs::write(&path, format!("\u{feff}{json}")).expect("write");
        store.create_category("Second").expect("create");
        assert_eq!(category_names(&store), ["Empty", "Second"]);
    }

    #[test]
    fn an_unparsable_sidecar_is_kept_when_it_is_overwritten() {
        let (_dir, store) = store();
        let note = Note::new("body");
        store.save(&note).expect("save");
        let broken = r#"{ "category": "Work", "#;
        std::fs::write(store.meta_path(note.id), broken).expect("break");

        store
            .update_note(note.id, |note| {
                note.pinned = true;
                Ok::<_, CoreError>(true)
            })
            .expect("update");
        assert!(store.load(note.id).expect("load").pinned);
        let aside = store.corrupt_meta_path(note.id);
        assert_eq!(std::fs::read_to_string(&aside).expect("aside"), broken);

        store
            .delete(note.id, DeleteMode::Permanent)
            .expect("delete");
        assert!(!aside.exists());
    }

    #[test]
    fn an_external_edit_moves_updated_at_forward() {
        let (_dir, store) = store();
        let mut note = Note::new("original");
        note.updated_at = Utc
            .with_ymd_and_hms(2024, 1, 2, 3, 4, 5)
            .single()
            .expect("date");
        store.save(&note).expect("save");
        assert_eq!(
            store.load(note.id).expect("load").updated_at,
            note.updated_at,
            "Floret's own write is not an external edit, whatever the file time"
        );

        // An editor: new content, new file time.
        let path = store.note_path(note.id);
        std::fs::write(&path, "edited outside").expect("edit");
        let mtime = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        set_mtime(&path, mtime);
        let edited = store.load(note.id).expect("load");
        assert_eq!(edited.updated_at, DateTime::<Utc>::from(mtime));
        assert_eq!(store.load(note.id).expect("again"), edited, "stable");

        // A sync tool that restores an old file time.
        set_mtime(&path, SystemTime::UNIX_EPOCH);
        let synced = store.load(note.id).expect("load");
        assert!(synced.updated_at > note.updated_at);

        // Changing metadata adopts the edit without looking like a new one.
        let (stored, _) = store
            .update_note(note.id, |note| {
                note.pinned = true;
                Ok::<_, CoreError>(true)
            })
            .expect("update");
        assert_eq!(stored.updated_at, synced.updated_at);
        set_mtime(&path, mtime);
        assert_eq!(
            store.load(note.id).expect("load").updated_at,
            synced.updated_at
        );
    }

    #[test]
    fn sidecars_without_a_body_hash_keep_their_timestamp() {
        let (_dir, store) = store();
        let note = Note::new("body");
        store.save(&note).expect("save");
        let path = store.meta_path(note.id);
        let mut legacy: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).expect("read")).expect("json");
        legacy.as_object_mut().expect("object").remove("body_hash");
        std::fs::write(&path, serde_json::to_vec(&legacy).expect("json")).expect("write");
        assert_eq!(store.load(note.id).expect("load"), note);
    }

    #[test]
    fn body_hash_is_a_fixed_part_of_the_format() {
        // Published FNV-1a test vectors.
        assert_eq!(body_hash(""), "cbf29ce484222325");
        assert_eq!(body_hash("a"), "af63dc4c8601ec8c");
        assert_eq!(body_hash("foobar"), "85944171f73967e8");
    }

    #[test]
    fn unreadable_notes_are_listed_apart_from_deleted_ones() {
        let (_dir, store) = store();
        let good = Note::new("good");
        let bad = Note::new("bad");
        store.save(&good).expect("save");
        store.save(&bad).expect("save");
        // UTF-16, as `>` in Windows PowerShell writes it.
        std::fs::write(store.note_path(bad.id), b"\xff\xfeb\0a\0d\0").expect("write");

        let listing = store.list_all().expect("list");
        assert_eq!(listing.ids().collect::<Vec<_>>(), vec![good.id, bad.id]);
        assert_eq!(listing.notes, vec![good.clone()]);
        assert!(matches!(
            listing.into_notes_with(&[good.id, bad.id]),
            Err(CoreError::Io { .. })
        ));
        let notes = store
            .list_all()
            .expect("list")
            .into_notes_with(&[good.id])
            .expect("readable");
        assert_eq!(notes, store.list().expect("list"));
    }

    #[test]
    fn shaded_flag_is_backward_compatible_and_persists() {
        let (_dir, store) = store();
        let mut note = Note::new("- [ ] rolled up");
        note.geometry = NoteGeometry {
            x: 5.0,
            y: 6.0,
            width: 300.0,
            height: 260.0,
        };
        store.save(&note).expect("save");

        // A sidecar written before tiles could roll up.
        let path = store.meta_path(note.id);
        let mut legacy: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).expect("read")).expect("json");
        assert_eq!(
            legacy.as_object_mut().expect("object").remove("shaded"),
            Some(serde_json::Value::Bool(false))
        );
        std::fs::write(&path, serde_json::to_vec(&legacy).expect("json")).expect("write");
        assert_eq!(store.load(note.id).expect("legacy loads"), note);

        // Rolled up: the flag and the unshaded height survive a restart.
        note.shaded = true;
        store.save(&note).expect("save shaded");
        let reopened = FsNoteStore::open(store.data_dir()).expect("reopen");
        let loaded = reopened.load(note.id).expect("load");
        assert!(loaded.shaded);
        assert_eq!(loaded.geometry.height, 260.0);
        assert_eq!(loaded, note);
    }

    #[test]
    fn invalid_utf8_note_is_skipped_by_list_but_reported_by_load() {
        let (_dir, store) = store();
        let good = Note::new("good");
        store.save(&good).expect("save");
        let bad = NoteId::new();
        std::fs::write(store.note_path(bad), [0xff, 0xfe, 0x00, 0xc3]).expect("write");

        assert_eq!(store.list().expect("list"), vec![good]);
        assert!(matches!(store.load(bad), Err(CoreError::Io { .. })));
    }

    #[test]
    fn load_missing_note_is_not_found() {
        let (_dir, store) = store();
        let id = NoteId::new();
        assert!(matches!(store.load(id), Err(CoreError::NoteNotFound(missing)) if missing == id));
    }

    #[test]
    fn delete_removes_body_and_sidecar() {
        let (_dir, store) = store();
        let note = Note::new("bye");
        store.save(&note).expect("save");
        store
            .delete(note.id, DeleteMode::Permanent)
            .expect("delete");
        assert!(!store.note_path(note.id).exists());
        assert!(!store.meta_path(note.id).exists());
        assert!(matches!(
            store.delete(note.id, DeleteMode::Permanent),
            Err(CoreError::NoteNotFound(_))
        ));
    }

    #[test]
    fn delete_of_missing_note_cleans_orphaned_sidecar() {
        let (_dir, store) = store();
        let id = NoteId::new();
        std::fs::write(store.meta_path(id), "{}").expect("orphan");
        assert!(matches!(
            store.delete(id, DeleteMode::Permanent),
            Err(CoreError::NoteNotFound(_))
        ));
        assert!(!store.meta_path(id).exists());
    }

    #[test]
    fn save_validates_and_normalizes_categories() {
        let (_dir, store) = store();
        let bad = note_in("x", "a/b");
        assert!(matches!(
            store.save(&bad),
            Err(CoreError::InvalidCategory(_))
        ));
        assert!(
            !store.note_path(bad.id).exists(),
            "nothing written on error"
        );

        let padded = note_in("x", "  Work  ");
        store.save(&padded).expect("save");
        assert_eq!(store.load(padded.id).expect("load").category, "Work");

        let blank = note_in("y", "   ");
        store.save(&blank).expect("save");
        assert_eq!(store.load(blank.id).expect("load").category, "");
        assert_eq!(category_names(&store), vec!["Work"]);
    }

    #[test]
    fn categories_persist_even_when_empty_and_include_used_ones() {
        let (dir, store) = store();
        store.create_category("Empty").expect("create");
        store.create_category(" Ideas ").expect("create");
        store.save(&note_in("x", "Work")).expect("save");
        assert_eq!(category_names(&store), vec!["Empty", "Ideas", "Work"]);

        // A category only known from a sidecar (e.g. hand-edited data) is
        // still listed, after the ones in the file.
        std::fs::remove_file(store.categories_file()).expect("remove list");
        assert_eq!(category_names(&store), vec!["Work"]);

        let reopened = FsNoteStore::open(dir.path().join("data")).expect("reopen");
        reopened.create_category("Later").expect("create");
        assert_eq!(category_names(&reopened), vec!["Later", "Work"]);
    }

    #[test]
    fn create_category_rejects_duplicates_and_invalid_names() {
        let (_dir, store) = store();
        assert_eq!(
            store.create_category("Work").expect("create").as_str(),
            "Work"
        );
        assert!(
            matches!(store.create_category(" Work "), Err(CoreError::CategoryExists(n)) if n == "Work")
        );
        store.save(&note_in("x", "Home")).expect("save");
        assert!(matches!(
            store.create_category("Home"),
            Err(CoreError::CategoryExists(_))
        ));
        for bad in ["", "  ", "a/b", "x..y", "tab\there"] {
            assert!(
                matches!(
                    store.create_category(bad),
                    Err(CoreError::InvalidCategory(_))
                ),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn rename_category_moves_notes_and_keeps_position() {
        let (_dir, store) = store();
        store.create_category("A").expect("create");
        store.create_category("B").expect("create");
        store.create_category("C").expect("create");
        let in_b = note_in("in b", "B");
        let other = note_in("other", "C");
        store.save(&in_b).expect("save");
        store.save(&other).expect("save");
        let before = store.load(in_b.id).expect("load").updated_at;

        assert_eq!(store.rename_category("B", " Beta ").expect("rename"), 1);
        assert_eq!(category_names(&store), vec!["A", "Beta", "C"]);
        let moved = store.load(in_b.id).expect("load");
        assert_eq!(moved.category, "Beta");
        assert_eq!(moved.updated_at, before, "recategorizing is not an edit");
        assert_eq!(store.load(other.id).expect("load").category, "C");
    }

    #[test]
    fn rename_category_errors() {
        let (_dir, store) = store();
        store.create_category("A").expect("create");
        store.create_category("B").expect("create");
        assert!(
            matches!(store.rename_category("Missing", "X"), Err(CoreError::CategoryNotFound(n)) if n == "Missing")
        );
        assert!(
            matches!(store.rename_category("A", "B"), Err(CoreError::CategoryExists(n)) if n == "B")
        );
        assert!(matches!(
            store.rename_category("A", "../x"),
            Err(CoreError::InvalidCategory(_))
        ));
        assert!(matches!(
            store.rename_category("", "X"),
            Err(CoreError::CategoryNotFound(_))
        ));
        assert_eq!(store.rename_category("A", "A").expect("no-op"), 0);
        assert_eq!(category_names(&store), vec!["A", "B"]);
    }

    #[test]
    fn rename_category_known_only_from_notes() {
        let (_dir, store) = store();
        store.save(&note_in("x", "Implicit")).expect("save");
        std::fs::remove_file(store.categories_file()).expect("remove list");
        assert_eq!(
            store
                .rename_category("Implicit", "Explicit")
                .expect("rename"),
            1
        );
        assert_eq!(category_names(&store), vec!["Explicit"]);
    }

    #[test]
    fn delete_category_uncategorizes_but_never_deletes_notes() {
        let (_dir, store) = store();
        let a = note_in("a", "Trash me");
        let b = note_in("b", "Trash me");
        let keep = note_in("keep", "Keep");
        for note in [&a, &b, &keep] {
            store.save(note).expect("save");
        }
        assert_eq!(store.delete_category("Trash me").expect("delete"), 2);
        assert_eq!(category_names(&store), vec!["Keep"]);
        let notes = store.list().expect("list");
        assert_eq!(notes.len(), 3, "no note was deleted");
        assert_eq!(store.load(a.id).expect("load").category, "");
        assert_eq!(store.load(b.id).expect("load").category, "");
        assert_eq!(store.load(keep.id).expect("load").category, "Keep");
        assert!(matches!(
            store.delete_category("Trash me"),
            Err(CoreError::CategoryNotFound(_))
        ));
        assert!(matches!(
            store.delete_category(""),
            Err(CoreError::CategoryNotFound(_))
        ));
    }

    #[test]
    fn search_orders_and_filters() {
        let (_dir, store) = store();
        let mut old_pinned = note_in("milk and honey", "Home");
        old_pinned.pinned = true;
        old_pinned.updated_at = Utc
            .with_ymd_and_hms(2020, 1, 1, 0, 0, 0)
            .single()
            .expect("date");
        let mut recent = note_in("Buy MILK", "");
        recent.updated_at = Utc
            .with_ymd_and_hms(2025, 1, 1, 0, 0, 0)
            .single()
            .expect("date");
        let mut older = note_in("# Milkshake recipe", "Home");
        older.updated_at = Utc
            .with_ymd_and_hms(2023, 1, 1, 0, 0, 0)
            .single()
            .expect("date");
        let unrelated = note_in("bread", "Home");
        for note in [&old_pinned, &recent, &older, &unrelated] {
            store.save(note).expect("save");
        }

        let ids = |notes: Vec<Note>| notes.into_iter().map(|n| n.id).collect::<Vec<_>>();
        assert_eq!(
            ids(store.search("milk", None).expect("search")),
            vec![old_pinned.id, recent.id, older.id]
        );
        assert_eq!(
            ids(store.search("milk", Some("Home")).expect("search")),
            vec![old_pinned.id, older.id]
        );
        assert_eq!(
            ids(store.search("", Some("")).expect("search")),
            vec![recent.id]
        );
        assert_eq!(
            ids(store.search("home bread", None).expect("search")),
            vec![unrelated.id]
        );
        assert!(store.search("cheese", None).expect("search").is_empty());
    }

    #[test]
    fn import_preserves_content_and_assigns_category() {
        let (dir, store) = store();
        let src = dir.path().join("Shopping List.MD");
        std::fs::write(&src, "\u{feff}# Groceries\r\n\r\n- [ ] eggs\r\n").expect("write");
        let note = store.import_markdown_file(&src, " Home ").expect("import");
        assert_eq!(note.body, "# Groceries\r\n\r\n- [ ] eggs\r\n");
        assert_eq!(note.category, "Home");
        assert_eq!(note.title_override, None, "body already has a title");
        assert_eq!(store.load(note.id).expect("load"), note);
        assert_eq!(category_names(&store), vec!["Home"]);
    }

    #[test]
    fn import_uses_file_name_when_body_has_no_title() {
        let (dir, store) = store();
        let src = dir.path().join("empty idea.txt");
        std::fs::write(&src, "").expect("write");
        let note = store.import_markdown_file(&src, "").expect("import");
        assert_eq!(note.display_title("Untitled"), "empty idea");
        assert_eq!(note.category, "");
    }

    #[test]
    fn import_rejects_unsupported_or_undecodable_files() {
        let (dir, store) = store();
        let png = dir.path().join("x.png");
        std::fs::write(&png, "x").expect("write");
        assert!(
            matches!(store.import_markdown_file(&png, ""), Err(CoreError::UnsupportedImportFile(p)) if p == png)
        );
        let no_ext = dir.path().join("README");
        assert!(matches!(
            store.import_markdown_file(&no_ext, ""),
            Err(CoreError::UnsupportedImportFile(_))
        ));

        let binary = dir.path().join("bad.md");
        std::fs::write(&binary, [0xff, 0xfe, 0xfd]).expect("write");
        assert!(matches!(
            store.import_markdown_file(&binary, ""),
            Err(CoreError::Io { .. })
        ));
        let missing = dir.path().join("missing.md");
        assert!(
            store
                .import_markdown_file(&missing, "")
                .expect_err("missing")
                .is_not_found()
        );
        let src = dir.path().join("ok.md");
        std::fs::write(&src, "ok").expect("write");
        assert!(matches!(
            store.import_markdown_file(&src, "a\\b"),
            Err(CoreError::InvalidCategory(_))
        ));
        assert!(
            store.list().expect("list").is_empty(),
            "failed imports leave no notes"
        );
    }

    #[test]
    fn import_rejects_oversized_files() {
        let (dir, store) = store();
        let huge = dir.path().join("huge.md");
        std::fs::File::create(&huge)
            .and_then(|file| file.set_len(MAX_IMPORT_BYTES + 1))
            .expect("sparse file");
        assert!(matches!(
            store.import_markdown_file(&huge, ""),
            Err(CoreError::TooLarge { size, limit, .. })
                if size == MAX_IMPORT_BYTES + 1 && limit == MAX_IMPORT_BYTES
        ));
        assert!(store.list().expect("list").is_empty());
    }

    #[test]
    fn bounded_reads_cap_the_bytes_actually_read() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("ten.txt");
        std::fs::write(&path, b"0123456789").expect("write");
        assert_eq!(
            read_bounded(&path, "file", 10).expect("fits"),
            b"0123456789"
        );
        assert!(matches!(
            read_bounded(&path, "file", 4),
            Err(CoreError::TooLarge {
                size: 10,
                limit: 4,
                ..
            })
        ));
        assert!(
            read_bounded(&dir.path().join("missing"), "file", 4)
                .expect_err("missing")
                .is_not_found()
        );
    }

    #[cfg(unix)]
    #[test]
    fn bounded_reads_stop_on_endless_devices() {
        // `/dev/zero` reports size 0 and never ends.
        assert!(matches!(
            read_bounded(Path::new("/dev/zero"), "file", 1024),
            Err(CoreError::TooLarge { limit: 1024, .. })
        ));
    }

    #[test]
    fn export_writes_pure_markdown() {
        let (dir, store) = store();
        let mut note = note_in("# Export me\r\n\r\nbody", "Work");
        note.title_override = Some("Ignored".into());
        store.save(&note).expect("save");

        let dest = dir.path().join("out").join("export.md");
        store.export_markdown_file(note.id, &dest).expect("export");
        assert_eq!(std::fs::read_to_string(&dest).expect("read"), note.body);

        assert!(matches!(
            store.export_markdown_file(NoteId::new(), &dest),
            Err(CoreError::NoteNotFound(_))
        ));
    }

    #[test]
    fn import_export_round_trip() {
        let (dir, store) = store();
        let original = "# Title\n\n| a | b |\n| - | - |\n| 1 | 2 |\n";
        let src = dir.path().join("in.md");
        std::fs::write(&src, original).expect("write");
        let note = store.import_markdown_file(&src, "").expect("import");
        let dest = dir.path().join("out.md");
        store.export_markdown_file(note.id, &dest).expect("export");
        assert_eq!(std::fs::read_to_string(dest).expect("read"), original);
    }

    #[test]
    fn save_image_validates_and_returns_relative_path() {
        let (_dir, store) = store();
        let rel = store.save_image_bytes(b"\x89PNG", ".PNG").expect("save");
        assert!(rel.starts_with("images/") && rel.ends_with(".png"), "{rel}");
        let path = store.resolve_image_path(&rel).expect("resolve");
        assert_eq!(std::fs::read(&path).expect("read"), b"\x89PNG");
        assert!(path.starts_with(store.images_dir()));

        for ext in ["jpg", "JPEG", "webp", "gif", "svg"] {
            assert!(store.save_image_bytes(b"x", ext).is_ok(), "{ext}");
        }
        for ext in ["exe", "", ".", "png/..", "bmp"] {
            assert!(
                matches!(store.save_image_bytes(b"x", ext), Err(CoreError::InvalidImageExtension(e)) if e == ext),
                "{ext:?}"
            );
        }
        assert!(matches!(
            store.save_image_bytes(b"", "png"),
            Err(CoreError::EmptyImage)
        ));
    }

    #[test]
    fn save_image_rejects_oversized_images() {
        let (_dir, store) = store();
        // `vec!` of zeros is a lazily zeroed allocation, so this stays cheap.
        let too_big = vec![0u8; usize::try_from(MAX_IMAGE_BYTES + 1).expect("fits usize")];
        assert!(matches!(
            store.save_image_bytes(&too_big, "png"),
            Err(CoreError::TooLarge { limit, .. }) if limit == MAX_IMAGE_BYTES
        ));
        assert_eq!(
            std::fs::read_dir(store.images_dir())
                .expect("read_dir")
                .count(),
            0,
            "nothing is written"
        );
    }

    #[test]
    fn safe_image_file_names() {
        for good in ["a.png", "My Cat.JPG", "日本.webp", "x.y.svg", "console.png"] {
            assert!(is_safe_image_file_name(good), "{good:?}");
        }
        for bad in [
            "",
            ".",
            "..",
            "a",
            "a.txt",
            "a.png.exe",
            "../a.png",
            "sub/a.png",
            "sub\\a.png",
            "C:a.png",
            "a.png:stream",
            "CON.png",
            "lpt1.gif",
            "a\u{0}.png",
            "/etc/passwd",
        ] {
            assert!(!is_safe_image_file_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn resolve_image_path_accepts_reference_variants() {
        let (_dir, store) = store();
        let base = store.images_dir();
        assert_eq!(
            store.resolve_image_path("images/a.png").expect("plain"),
            base.join("a.png")
        );
        assert_eq!(
            store
                .resolve_image_path("./images/a.png?v=1#x")
                .expect("dotted"),
            base.join("a.png")
        );
        assert_eq!(
            store.resolve_image_path("Images/a.PNG").expect("case"),
            base.join("a.PNG")
        );
        assert_eq!(
            store
                .resolve_image_path("images/my%20cat.png")
                .expect("encoded"),
            base.join("my cat.png")
        );
    }

    #[test]
    fn resolve_image_path_blocks_traversal() {
        let (_dir, store) = store();
        for bad in [
            "",
            "images/",
            "a.png",
            "../a.png",
            "images/../a.png",
            "images/..",
            "images/sub/a.png",
            "images\\a.png",
            "images/..\\a.png",
            "/etc/passwd.png",
            "C:\\Windows\\x.png",
            "images/C:x.png",
            "images/a.png:stream",
            "images/%2e%2e%2fsecret.png",
            "images/%2e%2e",
            "images/CON.png",
            "images/com1.jpg",
            "images/nul",
            "images/a%00.png",
            "https://example.com/images/a.png",
        ] {
            let result = store.resolve_image_path(bad);
            assert!(
                matches!(result, Err(CoreError::PathTraversal(_))),
                "{bad:?} resolved to {result:?}"
            );
        }
        assert!(matches!(
            store.resolve_image_path("images/script.js"),
            Err(CoreError::InvalidImageExtension(_))
        ));
        assert!(
            store.resolve_image_path("images/console.png").is_ok(),
            "only exact device names are reserved"
        );
    }

    #[cfg(unix)]
    #[test]
    fn resolve_image_path_rejects_symlink_escape() {
        let (dir, store) = store();
        let outside = dir.path().join("secret.png");
        std::fs::write(&outside, "secret").expect("write");
        std::os::unix::fs::symlink(&outside, store.images_dir().join("link.png")).expect("symlink");
        assert!(matches!(
            store.resolve_image_path("images/link.png"),
            Err(CoreError::PathTraversal(_))
        ));
    }

    #[test]
    fn clean_unused_images_keeps_referenced_and_session_images() {
        let (dir, store) = store();
        let images = store.images_dir();
        for name in [
            "md.png",
            "html.GIF",
            "My Cat.jpg",
            "link.webp",
            "unused.png",
            "unused2.svg",
        ] {
            std::fs::write(images.join(name), "img").expect("write");
        }
        std::fs::write(images.join("notes.txt"), "not an image").expect("write");
        std::fs::create_dir(images.join("folder.png")).expect("dir");

        store
            .save(&Note::new(
                "![a](images/MD.png)\n\n<img src=\"images/html.gif\">\n\n![c](images/My%20Cat.jpg) [l](images/link.webp)",
            ))
            .expect("save");
        // A Markdown file that is not a well-formed note still protects its images.
        std::fs::write(
            store.notes_dir().join("loose.md"),
            "![x](images/unused2.svg)",
        )
        .expect("loose");
        let pasted = store.save_image_bytes(b"new", "png").expect("paste");

        assert_eq!(
            store
                .clean_unused_images_with(DeleteMode::Permanent)
                .expect("clean"),
            1
        );
        assert!(!images.join("unused.png").exists());
        for kept in [
            "md.png",
            "html.GIF",
            "My Cat.jpg",
            "link.webp",
            "unused2.svg",
            "notes.txt",
        ] {
            assert!(images.join(kept).exists(), "{kept} must be kept");
        }
        assert!(images.join("folder.png").is_dir());
        assert!(
            store.resolve_image_path(&pasted).expect("resolve").exists(),
            "session image kept"
        );

        // A fresh instance (next app launch) no longer protects the unreferenced paste.
        let reopened = FsNoteStore::open(dir.path().join("data")).expect("reopen");
        assert_eq!(
            reopened
                .clean_unused_images_with(DeleteMode::Permanent)
                .expect("clean"),
            1
        );
        assert!(
            !reopened
                .resolve_image_path(&pasted)
                .expect("resolve")
                .exists()
        );
        assert_eq!(
            reopened
                .clean_unused_images_with(DeleteMode::Permanent)
                .expect("clean"),
            0
        );
    }

    fn edit(store: &FsNoteStore, id: NoteId, body: &str) {
        store
            .update_note::<CoreError>(id, |note| {
                note.set_body(body);
                Ok(true)
            })
            .expect("edit");
    }

    fn version_bodies(store: &FsNoteStore, id: NoteId) -> Vec<String> {
        store
            .versions(id)
            .expect("versions")
            .into_iter()
            .map(|version| version.body)
            .collect()
    }

    fn restore(store: &FsNoteStore, id: NoteId, saved_at: DateTime<Utc>) -> Result<(Note, bool)> {
        store.restore_version::<CoreError>(id, saved_at, |_| Ok(()))
    }

    #[test]
    fn an_edit_keeps_the_text_it_replaces() {
        let (_dir, store) = store();
        let note = Note::new("one");
        store.save(&note).expect("save");
        assert!(version_bodies(&store, note.id).is_empty());
        assert!(!store.history_dir().exists(), "only created when needed");

        edit(&store, note.id, "two");
        edit(&store, note.id, "three");
        assert_eq!(version_bodies(&store, note.id), ["two", "one"]);

        // Metadata is not text.
        store
            .update_note::<CoreError>(note.id, |note| {
                note.pinned = true;
                Ok(true)
            })
            .expect("pin");
        assert_eq!(version_bodies(&store, note.id), ["two", "one"]);
        assert!(matches!(
            store.versions(NoteId::new()),
            Err(CoreError::NoteNotFound(_))
        ));
    }

    #[test]
    fn blank_texts_are_not_worth_a_version() {
        let (_dir, store) = store();
        let note = Note::new(" \n");
        store.save(&note).expect("save");
        edit(&store, note.id, "typed");
        assert!(version_bodies(&store, note.id).is_empty());
        edit(&store, note.id, "");
        assert_eq!(version_bodies(&store, note.id), ["typed"], "cleared");
    }

    #[test]
    fn a_run_of_own_saves_keeps_one_version_per_interval() {
        let dir = tempfile::tempdir().expect("tempdir");
        let open = || FsNoteStore::open(dir.path().join("data")).expect("open");
        let editor = open().with_history_interval(Duration::from_secs(3600));
        let note = Note::new("before");
        editor.save(&note).expect("save");
        // The first edit of a run always keeps what was there.
        for typed in ["b", "be", "bet", "bett"] {
            edit(&editor, note.id, typed);
        }
        assert_eq!(version_bodies(&editor, note.id), ["before"]);

        // Another writer replaces the typed text, then the editor (which had
        // unsaved text) replaces that: both are kept.
        edit(&open(), note.id, "from an agent");
        edit(&editor, note.id, "better");
        edit(&editor, note.id, "better!");
        assert_eq!(
            version_bodies(&editor, note.id),
            ["from an agent", "bett", "before"]
        );

        // A new run starts with the next launch.
        let relaunched = open().with_history_interval(Duration::from_secs(3600));
        edit(&relaunched, note.id, "best");
        assert_eq!(version_bodies(&relaunched, note.id)[0], "better!");
    }

    #[test]
    fn restoring_brings_a_text_back_and_can_be_undone() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = FsNoteStore::open(dir.path().join("data"))
            .expect("open")
            .with_history_interval(Duration::from_secs(3600));
        let mut note = Note::new("one");
        note.category = "Work".to_owned();
        store.save(&note).expect("save");
        edit(&store, note.id, "two");
        let before = store.load(note.id).expect("load");

        let version = store.versions(note.id).expect("versions").remove(0);
        let (restored, changed) = restore(&store, note.id, version.saved_at).expect("restore");
        assert!(changed);
        assert_eq!(restored.body, "one");
        assert_eq!(restored.category, "Work");
        assert!(restored.updated_at > before.updated_at, "an edit like any");
        // Within the interval, yet kept: the user may want it back.
        assert_eq!(version_bodies(&store, note.id), ["two", "one"]);
        let (_, changed) = restore(&store, note.id, version.saved_at).expect("restore");
        assert!(!changed, "the note has that text already");
        assert_eq!(version_bodies(&store, note.id), ["two", "one"]);

        let undo = store.versions(note.id).expect("versions").remove(0);
        restore(&store, note.id, undo.saved_at).expect("restore");
        assert_eq!(store.load(note.id).expect("load").body, "two");
    }

    #[test]
    fn restoring_respects_the_check_and_unknown_versions() {
        let (_dir, store) = store();
        let note = Note::new("one");
        store.save(&note).expect("save");
        edit(&store, note.id, "two");
        let version = store.versions(note.id).expect("versions").remove(0);

        let refused = store.restore_version(note.id, version.saved_at, |stored| {
            assert_eq!(stored.body, "two");
            Err::<(), _>(UpdateError::Precondition)
        });
        assert!(matches!(refused, Err(UpdateError::Precondition)));
        let unknown = version.saved_at + chrono::TimeDelta::seconds(1);
        assert!(matches!(
            restore(&store, note.id, unknown),
            Err(CoreError::VersionNotFound { id, .. }) if id == note.id
        ));
        assert_eq!(store.load(note.id).expect("load").body, "two");
    }

    #[test]
    fn history_is_deleted_with_its_note() {
        let (_dir, store) = store();
        let note = Note::new("secret");
        store.save(&note).expect("save");
        edit(&store, note.id, "redacted");
        assert!(store.history_path(note.id).exists());
        store
            .delete(note.id, DeleteMode::Permanent)
            .expect("delete");
        assert!(!store.history_path(note.id).exists());
    }

    #[test]
    fn an_unwritable_history_does_not_block_editing() {
        let (_dir, store) = store();
        let note = Note::new("one");
        store.save(&note).expect("save");
        // A file where the directory should be.
        std::fs::write(store.history_dir(), "in the way").expect("write");
        edit(&store, note.id, "two");
        assert_eq!(store.load(note.id).expect("load").body, "two");
    }

    #[test]
    fn clean_up_keeps_the_images_of_earlier_versions() {
        let (_dir, store) = store();
        std::fs::write(store.images_dir().join("old.png"), "img").expect("write");
        let note = Note::new("![](images/old.png)");
        store.save(&note).expect("save");
        edit(&store, note.id, "no image");
        let clean = || {
            store
                .clean_unused_images_with(DeleteMode::Permanent)
                .expect("clean")
        };
        assert_eq!(clean(), 0);
        store
            .delete(note.id, DeleteMode::Permanent)
            .expect("delete");
        assert_eq!(clean(), 1);
    }

    #[test]
    fn clean_up_refuses_to_guess_what_an_undecodable_note_references() {
        let (_dir, store) = store();
        let image = store.images_dir().join("x.png");
        std::fs::write(&image, b"png").expect("image");
        let utf16: Vec<u8> = "\u{feff}![](images/x.png)"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        std::fs::write(store.note_path(NoteId::new()), utf16).expect("note");

        assert!(
            store
                .clean_unused_images_with(DeleteMode::Permanent)
                .is_err()
        );
        assert!(image.exists());
    }

    #[test]
    fn a_failed_category_rename_moves_no_note() {
        let (_dir, store) = store();
        let first = note_in("first", "Old");
        let second = note_in("second", "Old");
        store.save(&first).expect("save");
        store.save(&second).expect("save");

        // A read-only sidecar stands in for a file another program locks.
        // On Unix that takes a directory in its place.
        let blocked = store.meta_path(second.id);
        let sidecar = std::fs::read(&blocked).expect("read");
        let block = |on: bool| {
            #[cfg(windows)]
            {
                let mut permissions = std::fs::metadata(&blocked).expect("meta").permissions();
                permissions.set_readonly(on);
                std::fs::set_permissions(&blocked, permissions).expect("permissions");
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let mode = if on { 0o500 } else { 0o700 };
                std::fs::set_permissions(store.meta_dir(), std::fs::Permissions::from_mode(mode))
                    .expect("permissions");
            }
        };
        block(true);
        let result = store.rename_category("Old", "New");
        block(false);
        // Root ignores file modes; nothing to test then.
        if result.is_err() {
            assert_eq!(category_names(&store), ["Old"]);
            assert_eq!(std::fs::read(&blocked).expect("read"), sidecar);
            assert_eq!(store.load(first.id).expect("load").category, "Old");
            assert_eq!(store.rename_category("Old", "New").expect("retry"), 2);
        }
        assert_eq!(category_names(&store), ["New"]);
    }

    #[test]
    fn clean_up_never_deletes_images_pasted_while_it_runs() {
        let (_dir, store) = store();
        let store = Arc::new(store);
        // Unreferenced leftovers give every clean-up run real work, widening
        // the window in which a paste could slip between the protection
        // snapshot and the deletions.
        for i in 0..40 {
            std::fs::write(store.images_dir().join(format!("old-{i}.png")), "x").expect("write");
        }
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cleaner = {
            let store = Arc::clone(&store);
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                let mut runs = 0;
                while !stop.load(std::sync::atomic::Ordering::Relaxed) || runs == 0 {
                    store
                        .clean_unused_images_with(DeleteMode::Permanent)
                        .expect("clean");
                    runs += 1;
                }
                runs
            })
        };
        let pasters: Vec<_> = (0..4)
            .map(|_| {
                let store = Arc::clone(&store);
                std::thread::spawn(move || {
                    (0..25)
                        .map(|_| store.save_image_bytes(b"img", "png").expect("paste"))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        let pasted: Vec<String> = pasters
            .into_iter()
            .flat_map(|paster| paster.join().expect("join paster"))
            .collect();
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(cleaner.join().expect("join cleaner") > 0);

        for rel in &pasted {
            assert!(
                store.resolve_image_path(rel).expect("resolve").exists(),
                "{rel} was pasted during a clean-up and must survive it"
            );
        }
        assert!(!store.images_dir().join("old-0.png").exists());
    }

    #[test]
    fn seed_welcome_note_only_once() {
        let (_dir, store) = store();
        let welcome = store
            .seed_welcome_note_if_empty(Locale::TraditionalChinese)
            .expect("seed")
            .expect("first run seeds");
        assert_eq!(
            welcome.body,
            Locale::TraditionalChinese.tr(TextKey::WelcomeNoteBody)
        );
        assert_eq!(
            welcome.display_title(""),
            Locale::TraditionalChinese.tr(TextKey::WelcomeNoteTitle)
        );
        assert_eq!(store.list().expect("list"), vec![welcome.clone()]);
        assert!(store.seeded_marker().exists());

        assert_eq!(
            store
                .seed_welcome_note_if_empty(Locale::English)
                .expect("seed"),
            None
        );
        store
            .delete(welcome.id, DeleteMode::Permanent)
            .expect("delete");
        assert_eq!(
            store
                .seed_welcome_note_if_empty(Locale::English)
                .expect("seed"),
            None,
            "deleting every note must not re-create the welcome note"
        );
        assert!(store.list().expect("list").is_empty());
    }

    #[test]
    fn seed_skips_existing_data_but_marks_it() {
        let (_dir, store) = store();
        store.save(&Note::new("existing")).expect("save");
        assert_eq!(
            store
                .seed_welcome_note_if_empty(Locale::English)
                .expect("seed"),
            None
        );
        assert!(store.seeded_marker().exists());
        assert_eq!(store.list().expect("list").len(), 1);
    }

    #[test]
    fn open_sweeps_only_stale_temp_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        let data = dir.path().join("data");
        let store = FsNoteStore::open(&data).expect("open");
        let stale = store.notes_dir().join(".floret-stale.tmp");
        let fresh = store.meta_dir().join(".floret-fresh.tmp");
        let user_file = store.notes_dir().join("keep.tmp");
        for path in [&stale, &fresh, &user_file] {
            std::fs::write(path, "x").expect("write");
        }
        let two_hours_ago = SystemTime::now() - Duration::from_secs(2 * 60 * 60);
        set_mtime(&stale, two_hours_ago);
        set_mtime(&user_file, two_hours_ago);
        drop(store);

        let _reopened = FsNoteStore::open(&data).expect("reopen");
        assert!(!stale.exists());
        assert!(fresh.exists(), "possibly in-flight write kept");
        assert!(user_file.exists(), "only our own temp files are swept");
    }

    #[test]
    fn unchanged_saves_do_not_rewrite_the_body() {
        let (_dir, store) = store();
        let mut note = Note::new("same body");
        store.save(&note).expect("save");
        let path = store.note_path(note.id);
        let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        set_mtime(&path, old);

        note.geometry.x += 50.0;
        store.save(&note).expect("save geometry");
        assert_eq!(
            std::fs::metadata(&path)
                .expect("meta")
                .modified()
                .expect("mtime"),
            old
        );
        assert_eq!(
            store.load(note.id).expect("load").geometry.x,
            note.geometry.x
        );
    }

    #[test]
    fn concurrent_saves_and_reads() {
        let (_dir, store) = store();
        let store = Arc::new(store);
        let writers: Vec<_> = (0..4)
            .map(|t| {
                let store = Arc::clone(&store);
                std::thread::spawn(move || {
                    for i in 0..15 {
                        let note = note_in(&format!("thread {t} note {i}"), &format!("Cat {t}"));
                        store.save(&note).expect("save");
                        store.list().expect("list while writing");
                    }
                })
            })
            .collect();
        for writer in writers {
            writer.join().expect("join");
        }
        assert_eq!(store.list().expect("list").len(), 60);
        assert_eq!(store.list_categories().expect("categories").len(), 4);
    }

    /// Two stores on one folder share no in-process lock, exactly like the
    /// GUI and `floret-cli`: only the lock file keeps them apart. Without
    /// it, `categories.json` and the shared note lose updates, and readers
    /// catch a body whose sidecar is not written yet.
    #[test]
    fn two_stores_on_one_folder_never_lose_updates() {
        const THREADS_PER_STORE: usize = 2;
        // Every write is fsynced; a few rounds already interleave plenty.
        const ROUNDS: usize = 8;

        let (dir, first) = store();
        let second = FsNoteStore::open(dir.path().join("data")).expect("second store");
        let shared = Note::new("shared");
        first.save(&shared).expect("save shared");
        let stores = [Arc::new(first), Arc::new(second)];

        let workers: Vec<_> = stores
            .iter()
            .enumerate()
            .flat_map(|(s, store)| (0..THREADS_PER_STORE).map(move |t| (s, t, Arc::clone(store))))
            .map(|(s, t, store)| {
                std::thread::spawn(move || {
                    for i in 0..ROUNDS {
                        let tag = format!("S{s}T{t}R{i}");
                        store.create_category(&tag).expect("create category");
                        store
                            .update_note(shared.id, |note| {
                                note.set_body(format!("{}\n{tag}", note.body));
                                Ok::<_, CoreError>(true)
                            })
                            .expect("append to shared note");
                        // Body and category agree, so a reader that saw one
                        // without the other is caught below.
                        store.save(&note_in(&tag, &tag)).expect("save note");
                        for note in store.list().expect("list while writing") {
                            if note.id != shared.id {
                                assert_eq!(note.body, note.category, "torn note seen");
                            }
                        }
                    }
                })
            })
            .collect();
        for worker in workers {
            worker.join().expect("join worker");
        }

        let tags: Vec<String> = (0..stores.len())
            .flat_map(|s| {
                (0..THREADS_PER_STORE)
                    .flat_map(move |t| (0..ROUNDS).map(move |i| format!("S{s}T{t}R{i}")))
            })
            .collect();
        let reopened = FsNoteStore::open(dir.path().join("data")).expect("reopen");
        let mut categories = category_names(&reopened);
        categories.sort();
        let mut expected = tags.clone();
        expected.sort();
        assert_eq!(categories, expected, "no category creation was lost");

        let body = reopened.load(shared.id).expect("shared").body;
        for tag in &tags {
            assert_eq!(
                body.lines().filter(|line| line == tag).count(),
                1,
                "{tag} appended exactly once"
            );
        }
        assert_eq!(reopened.list().expect("list").len(), tags.len() + 1);
    }

    #[test]
    fn a_lock_held_by_another_process_is_waited_for_then_reported() {
        let (_dir, mut store) = store();
        store.dir_lock.timeout = Duration::from_millis(50);
        let note = Note::new("before");
        store.save(&note).expect("save");
        let lock_path = store.data_dir().join(LOCK_FILE_NAME);
        assert!(lock_path.is_file(), "created on first use");
        // A separate handle behaves like another process's.
        let other = File::options()
            .read(true)
            .write(true)
            .open(&lock_path)
            .expect("open lock file");

        other.lock_shared().expect("shared lock elsewhere");
        assert_eq!(store.load(note.id).expect("readers share"), note);
        let mut edited = note.clone();
        edited.set_body("after");
        assert!(matches!(
            store.save(&edited),
            Err(CoreError::DataDirLocked(dir)) if dir == store.data_dir()
        ));
        other.unlock().expect("unlock");

        other.lock().expect("exclusive lock elsewhere");
        assert!(matches!(store.list(), Err(CoreError::DataDirLocked(_))));
        assert!(matches!(
            store.create_category("Blocked"),
            Err(CoreError::DataDirLocked(_))
        ));
        other.unlock().expect("unlock");

        assert_eq!(store.load(note.id).expect("load").body, "before");
        assert!(category_names(&store).is_empty(), "nothing was written");
        store.save(&edited).expect("save once released");
        assert_eq!(store.load(note.id).expect("load").body, "after");
    }

    #[test]
    fn a_waiting_writer_proceeds_as_soon_as_the_lock_is_released() {
        let (_dir, store) = store();
        let lock_path = store.data_dir().join(LOCK_FILE_NAME);
        let other = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
            .expect("open lock file");
        other.lock().expect("exclusive lock elsewhere");
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            other.unlock().expect("unlock");
        });
        let started = Instant::now();
        store.create_category("Waited").expect("waits, then writes");
        assert!(started.elapsed() >= Duration::from_millis(50));
        releaser.join().expect("join");
        assert_eq!(category_names(&store), vec!["Waited"]);
    }

    #[derive(Debug)]
    enum UpdateError {
        Core(CoreError),
        Precondition,
    }

    impl From<CoreError> for UpdateError {
        fn from(error: CoreError) -> Self {
            Self::Core(error)
        }
    }

    #[test]
    fn update_note_writes_only_accepted_valid_changes() {
        let (_dir, store) = store();
        let note = note_in("# Body", "Work");
        store.save(&note).expect("save");
        let path = store.note_path(note.id);
        let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        set_mtime(&path, old);

        let refused = store.update_note(note.id, |note| {
            note.set_body("refused");
            Err::<bool, _>(UpdateError::Precondition)
        });
        assert!(matches!(refused, Err(UpdateError::Precondition)));
        let (unchanged, written) = store
            .update_note(note.id, |note| {
                note.set_body("discarded");
                Ok::<_, CoreError>(false)
            })
            .expect("no-op");
        assert!(!written);
        assert_eq!(unchanged.body, "# Body", "the stored note is returned");
        assert_eq!(
            std::fs::metadata(&path)
                .expect("meta")
                .modified()
                .expect("mtime"),
            old,
            "nothing was rewritten"
        );

        let invalid = store.update_note(note.id, |note| {
            note.category = "a/b".into();
            Ok::<_, CoreError>(true)
        });
        assert!(matches!(invalid, Err(CoreError::InvalidCategory(_))));

        let (updated, written) = store
            .update_note(note.id, |note| {
                note.set_body("# Edited");
                note.category = "  Home ".into();
                Ok::<_, CoreError>(true)
            })
            .expect("update");
        assert!(written);
        assert_eq!(updated.category, "Home", "returned as stored");
        assert_eq!(store.load(note.id).expect("load"), updated);
        assert_eq!(category_names(&store), vec!["Work", "Home"]);

        let missing = NoteId::new();
        assert!(matches!(
            store.update_note(missing, |_| Ok::<_, UpdateError>(true)),
            Err(UpdateError::Core(CoreError::NoteNotFound(id))) if id == missing
        ));
    }

    #[test]
    fn helper_edge_cases() {
        assert_eq!(percent_decode("a%20b"), "a b");
        assert_eq!(percent_decode("%E4%B8%AD"), "中");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz"), "%zz");
        assert_eq!(percent_decode("%ff"), "%ff", "invalid UTF-8 is left alone");
        assert!(is_windows_reserved_name("LPT9.txt"));
        assert!(is_windows_reserved_name("aux"));
        assert!(!is_windows_reserved_name("COM"));
        assert!(
            !is_windows_reserved_name("𠀀.png"),
            "non-ASCII stems do not panic"
        );
        assert_eq!(note_id_from_file_name(OsStr::new("x.md")), None);
        let id = NoteId::new();
        assert_eq!(
            note_id_from_file_name(OsStr::new(&format!("{id}.md"))),
            Some(id)
        );
        assert_eq!(
            note_id_from_file_name(OsStr::new(&format!("{id}.json"))),
            None
        );
        assert_eq!(
            note_id_from_file_name(OsStr::new(&format!("{}.md", id.as_uuid().simple()))),
            None
        );
    }

    #[test]
    fn hold_off_writers_blocks_other_stores_then_mark_moved_redirects() {
        let dir = tempfile::tempdir().expect("tempdir");
        let source = dir.path().join("source");
        let target = dir.path().join("target");
        let store_a = FsNoteStore::open(&source).expect("open a");
        let mut store_b = FsNoteStore::open(&source).expect("open b");
        store_b.dir_lock.timeout = Duration::from_millis(80);

        let note = Note::new("# Original");
        store_a.save(&note).expect("save");

        assert!(store_b.accepts_writes());
        let hold = store_a.hold_off_writers().expect("hold");
        assert!(!store_b.accepts_writes());
        // Readers continue while writers are blocked.
        assert_eq!(store_b.load(note.id).expect("read").body, "# Original");
        assert!(matches!(
            store_b.save(&Note::new("# Blocked")),
            Err(CoreError::DataDirLocked(_))
        ));

        hold.mark_moved(&target).expect("mark moved");
        assert!(matches!(
            store_b.load(note.id),
            Err(CoreError::DataDirMoved { ref from, ref to })
                if from == &source && to == &target
        ));
        assert!(matches!(
            store_b.save(&Note::new("# After move")),
            Err(CoreError::DataDirMoved { ref from, ref to })
                if from == &source && to == &target
        ));
    }

    #[test]
    fn delete_if_checks_precondition_under_lock() {
        let (_dir, store) = store();
        let note = Note::new("# Keep me");
        store.save(&note).expect("save");

        let refused = store.delete_if(note.id, DeleteMode::Permanent, |_| {
            Err::<(), _>(UpdateError::Precondition)
        });
        assert!(matches!(refused, Err(UpdateError::Precondition)));
        assert_eq!(store.load(note.id).expect("still exists").body, "# Keep me");

        store
            .delete_if::<UpdateError>(note.id, DeleteMode::Permanent, |loaded| {
                assert_eq!(loaded.body, "# Keep me");
                Ok(())
            })
            .expect("delete");
        assert!(matches!(
            store.load(note.id),
            Err(CoreError::NoteNotFound(id)) if id == note.id
        ));
    }
}
