//! Local-first filesystem note store.

use std::borrow::Cow;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::io::{ErrorKind, Read as _};
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, PoisonError, RwLock};
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    CATEGORIES_FILE_NAME, DeleteMode, IMAGE_EXTENSIONS, IMAGES_DIR_NAME, MAX_IMAGE_BYTES,
    MAX_IMPORT_BYTES, META_DIR_NAME, NOTES_DIR_NAME, NoteStore, SEEDED_MARKER_FILE_NAME,
    is_temp_file_name, read_lock, remove_file, write_atomic, write_lock,
};
use crate::error::{CoreError, Result};
use crate::i18n::{Locale, TextKey};
use crate::model::{CategoryName, Note, NoteColor, NoteGeometry, NoteId, NoteKind};

/// Version written into every metadata sidecar, for future migrations.
const META_SCHEMA_VERSION: u32 = 1;
/// Temp files older than this are leftovers of a crashed write, never an
/// in-flight one, and are removed when the store is opened.
const STALE_TEMP_FILE_AGE: Duration = Duration::from_secs(60 * 60);
/// File extensions accepted by [`FsNoteStore::import_markdown_file`].
const IMPORT_EXTENSIONS: [&str; 3] = ["md", "markdown", "txt"];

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
    title_override: Option<String>,
    created_at: Option<DateTime<Utc>>,
    updated_at: Option<DateTime<Utc>>,
}

impl NoteMeta {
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
            title_override: note.title_override.clone(),
            created_at: Some(note.created_at),
            updated_at: Some(note.updated_at),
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

/// Production [`NoteStore`]: plain Markdown files plus JSON sidecars under a
/// data directory (layout in the [module docs](super)).
///
/// All mutations are atomic per file ([`write_atomic`]) and serialized by an
/// in-process lock, so readers never see a body without its sidecar and
/// read-modify-write cycles (categories, image clean-up) cannot interleave.
/// One process should own a data directory at a time.
///
/// Reading is self-healing: a note file without a sidecar, or with an
/// unreadable one, loads with metadata synthesized from file times, and
/// stray files in the notes directory are skipped with a warning.
#[derive(Debug)]
pub struct FsNoteStore {
    root: PathBuf,
    lock: RwLock<()>,
    /// Lowercase names of images written through this instance. They are
    /// never garbage-collected by it, because the note that references a
    /// just-pasted image may not have been saved yet. Updated only while
    /// `lock` is held (read side), so the image clean-up, which holds the
    /// write side, sees every image that exists on disk in this set.
    session_images: Mutex<HashSet<String>>,
}

impl FsNoteStore {
    /// Opens (creating if needed) the store rooted at `data_dir` and removes
    /// temp files left behind by crashed writes.
    pub fn open(data_dir: impl Into<PathBuf>) -> Result<Self> {
        let store = Self {
            root: data_dir.into(),
            lock: RwLock::new(()),
            session_images: Mutex::default(),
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

    /// Path of a note's Markdown file (it may not exist).
    pub fn note_path(&self, id: NoteId) -> PathBuf {
        self.notes_dir().join(format!("{id}.md"))
    }

    fn meta_path(&self, id: NoteId) -> PathBuf {
        self.meta_dir().join(format!("{id}.json"))
    }

    fn categories_file(&self) -> PathBuf {
        self.root.join(CATEGORIES_FILE_NAME)
    }

    fn seeded_marker(&self) -> PathBuf {
        self.root.join(SEEDED_MARKER_FILE_NAME)
    }

    // ----- Categories --------------------------------------------------

    /// Every category: the ones in `categories.json` (creation order) followed
    /// by any other category still used by a note (sorted), so a category
    /// never disappears while notes are filed under it.
    pub fn list_categories(&self) -> Result<Vec<CategoryName>> {
        let _guard = read_lock(&self.lock);
        self.categories_unlocked()
    }

    /// Creates an empty category and returns its normalized name.
    pub fn create_category(&self, name: &str) -> Result<CategoryName> {
        let name = CategoryName::new(name)?;
        let _guard = write_lock(&self.lock);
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
        let _guard = write_lock(&self.lock);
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

        // Notes first: if this is interrupted, both names are listed and no
        // note is lost; the category file is fixed up last.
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
        let _guard = write_lock(&self.lock);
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

        let _guard = write_lock(&self.lock);
        self.write_note_unlocked(&note, category.as_ref())?;
        Ok(note)
    }

    /// Writes the note's Markdown body, and nothing else, to `dest`
    /// atomically.
    pub fn export_markdown_file(&self, id: NoteId, dest: &Path) -> Result<()> {
        let body = {
            let _guard = read_lock(&self.lock);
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
        let _guard = read_lock(&self.lock);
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

    /// Removes image files in the images directory that no Markdown file in
    /// the notes directory references, and returns how many were removed.
    ///
    /// The clean-up errs on the side of keeping files: references match
    /// case-insensitively and with or without percent-encoding, links and
    /// reference definitions count, images saved by this store instance are
    /// kept (their note may be unsaved), only files with image extensions
    /// are touched, and an unreadable note aborts the whole run. Callers
    /// should flush pending saves first.
    ///
    /// The write lock is held from the reference scan to the last deletion,
    /// which also blocks [`Self::save_image_bytes`]: an image pasted during
    /// the run waits for it, so it can never be deleted between being
    /// written and being protected.
    pub fn clean_unused_images_with(&self, mode: DeleteMode) -> Result<usize> {
        let _guard = write_lock(&self.lock);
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
        let _guard = write_lock(&self.lock);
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

    // ----- Internals (callers hold `self.lock`) --------------------------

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
            Ok(bytes) => match serde_json::from_slice(&bytes) {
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
            title_override: meta.title_override,
            created_at: meta.created_at.unwrap_or(times.created),
            updated_at: meta.updated_at.unwrap_or(times.modified),
        })
    }

    fn write_note_unlocked(&self, note: &Note, category: Option<&CategoryName>) -> Result<()> {
        // Body first: if the process dies before the sidecar is written the
        // note still loads (with synthesized metadata) instead of leaving an
        // orphaned sidecar and a lost body.
        write_if_changed(&self.note_path(note.id), note.body.as_bytes())?;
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

    fn write_meta_unlocked(&self, id: NoteId, meta: &NoteMeta) -> Result<()> {
        let path = self.meta_path(id);
        let json = serde_json::to_vec_pretty(meta).map_err(|e| CoreError::json(&path, e))?;
        write_if_changed(&path, &json)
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

    /// Moves every note in category `from` to `to`. `updated_at` is left
    /// alone: filing a note elsewhere is not an edit of its content.
    fn recategorize_unlocked(&self, from: &str, to: &str) -> Result<usize> {
        let mut moved = 0;
        for (id, mut meta) in self.metas_unlocked()? {
            if meta
                .valid_category(id)
                .is_some_and(|name| name.as_str() == from)
            {
                meta.schema_version = META_SCHEMA_VERSION;
                meta.id = Some(id);
                meta.category = to.to_owned();
                self.write_meta_unlocked(id, &meta)?;
                moved += 1;
            }
        }
        Ok(moved)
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
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|error| {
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

    /// Lowercase image file names referenced by any Markdown file in the
    /// notes directory (well-formed note or not), in raw and
    /// percent-decoded form.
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
            for image in crate::markdown::extract_local_images(&String::from_utf8_lossy(&bytes)) {
                let file = &image[IMAGES_DIR_NAME.len() + 1..];
                referenced.insert(file.to_lowercase());
                referenced.insert(percent_decode(file).to_lowercase());
            }
        }
        Ok(referenced)
    }
}

impl NoteStore for FsNoteStore {
    /// All readable notes ordered by id. A note that fails to load is
    /// skipped with a warning so one damaged file cannot hide all others.
    fn list(&self) -> Result<Vec<Note>> {
        let _guard = read_lock(&self.lock);
        let ids = self.note_ids_unlocked()?;
        let mut notes = Vec::with_capacity(ids.len());
        for id in ids {
            match self.load_unlocked(id) {
                Ok(note) => notes.push(note),
                Err(error) => tracing::warn!(%id, %error, "skipping unreadable note"),
            }
        }
        Ok(notes)
    }

    fn load(&self, id: NoteId) -> Result<Note> {
        let _guard = read_lock(&self.lock);
        self.load_unlocked(id)
    }

    /// Persists the note. A non-empty category must be a valid
    /// [`CategoryName`]; it is stored trimmed and added to the category
    /// list if new. Unchanged files are not rewritten.
    fn save(&self, note: &Note) -> Result<()> {
        let category = normalize_category(&note.category)?;
        let _guard = write_lock(&self.lock);
        self.write_note_unlocked(note, category.as_ref())
    }

    /// Removes the note file according to `mode` and its sidecar
    /// permanently (a note restored from the trash self-heals without it).
    fn delete(&self, id: NoteId, mode: DeleteMode) -> Result<()> {
        let _guard = write_lock(&self.lock);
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
        if let Err(error) = remove_if_exists(&meta_path) {
            tracing::warn!(path = %meta_path.display(), %error, "note deleted but its sidecar could not be removed");
        }
        Ok(())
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

/// Writes atomically unless the file already has exactly these bytes, which
/// avoids churn for sync tools when only metadata changed.
fn write_if_changed(path: &Path, bytes: &[u8]) -> Result<()> {
    if std::fs::read(path).is_ok_and(|existing| existing == bytes) {
        return Ok(());
    }
    write_atomic(path, bytes)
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
        note.title_override = Some("Custom".into());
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
            "title_override",
            "created_at",
            "updated_at",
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
}
