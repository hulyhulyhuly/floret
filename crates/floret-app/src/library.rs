//! The in-memory note library: a write-through cache over [`FsNoteStore`].
//!
//! Every mutation is written to disk first and only then applied to the
//! cache, so the cache never shows a state the store failed to persist. The
//! type is GPUI-free so its rules are unit-tested without a window system;
//! [`crate::state::AppState`] wraps it and turns changes into events.

use std::path::Path;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use floret_core::links::{FoundNote, LinkGraph, LinkTarget, LinkedNote};
use floret_core::model::{
    CategoryName, Note, NoteColor, NoteGeometry, NoteId, NoteKind, display_order,
};
use floret_core::search::{SearchQuery, collect_tags};
use floret_core::storage::{DeleteMode, FsNoteStore, NoteStore as _};
use floret_core::{CoreError, Result};

use crate::pending::PendingChanges;

/// Sidebar category selection.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum CategoryFilter {
    #[default]
    All,
    Uncategorized,
    Named(String),
}

impl CategoryFilter {
    /// The `category` argument of [`floret_core::model::search_notes`].
    pub fn as_query(&self) -> Option<&str> {
        match self {
            Self::All => None,
            Self::Uncategorized => Some(""),
            Self::Named(name) => Some(name),
        }
    }

    pub fn matches(&self, note: &Note) -> bool {
        note.in_category(self.as_query())
    }

    /// The category new notes get while this filter is selected, so a note
    /// created inside a category view stays visible there.
    pub fn category_for_new_note(&self) -> &str {
        match self {
            Self::Named(name) => name,
            Self::All | Self::Uncategorized => "",
        }
    }
}

/// Write-through cache of every note and category.
pub struct NoteLibrary {
    store: Arc<FsNoteStore>,
    /// Always sorted by [`display_order`].
    notes: Vec<Note>,
    categories: Vec<CategoryName>,
    /// Cached `(tag, count)` pairs across every note, sorted by count
    /// descending and then tag name ascending.
    tags: Vec<(String, usize)>,
    /// The links between `notes`, also those in their texts.
    links: LinkGraph,
    /// Set while the data folder is copied elsewhere: a write now would land
    /// in the folder being left behind, so every mutation fails with
    /// [`CoreError::DataDirBusy`] instead (editors keep such text unsaved and
    /// retry later).
    read_only: bool,
    /// Changes that could not be written and that no window holds any more.
    pending: PendingChanges,
}

impl NoteLibrary {
    /// Loads every note and category from `store`.
    pub fn load(store: FsNoteStore) -> Result<Self> {
        let mut library = Self {
            store: Arc::new(store),
            notes: Vec::new(),
            categories: Vec::new(),
            tags: Vec::new(),
            links: LinkGraph::default(),
            read_only: false,
            pending: PendingChanges::default(),
        };
        library.reload()?;
        Ok(library)
    }

    /// Refuses (or allows again) every mutation; see `read_only`.
    pub fn set_read_only(&mut self, read_only: bool) {
        self.read_only = read_only;
    }

    /// Re-reads everything from disk, e.g. after an external change, and
    /// reports whether anything in the library changed.
    ///
    /// A note that exists but cannot be read right now (saved by another
    /// program in a different encoding, or locked by it) stays as last seen.
    /// Dropping it would look like a deletion: its tile would close and its
    /// editor would discard unsaved text.
    pub fn reload(&mut self) -> Result<bool> {
        let listing = self.store.list_all()?;
        let mut notes = listing.notes;
        notes.extend(
            listing
                .unreadable
                .iter()
                .filter_map(|unreadable| self.note(unreadable.id).cloned()),
        );
        notes.sort_by(display_order);
        let categories = self.store.list_categories()?;
        let changed = notes != self.notes || categories != self.categories;
        self.notes = notes;
        self.categories = categories;
        if changed {
            self.refresh_tags();
            self.refresh_links();
        }
        Ok(changed)
    }

    /// Shared handle to the store, e.g. for background work.
    pub fn store(&self) -> &Arc<FsNoteStore> {
        &self.store
    }

    /// Every note in sidebar order.
    pub fn notes(&self) -> &[Note] {
        &self.notes
    }

    pub fn categories(&self) -> &[CategoryName] {
        &self.categories
    }

    /// Tags used across every note with their note counts, sorted by count
    /// descending and then tag name ascending.
    pub fn tags(&self) -> Vec<(String, usize)> {
        self.tags.clone()
    }

    pub fn note(&self, id: NoteId) -> Option<&Note> {
        self.notes.iter().find(|note| note.id == id)
    }

    /// Ids of the notes matching `query` in `filter`, in sidebar order.
    pub fn search_ids(&self, query: &str, filter: &CategoryFilter) -> Vec<NoteId> {
        let parsed = SearchQuery::parse(query);
        self.notes
            .iter()
            .filter(|note| filter.matches(note) && parsed.matches(note, &self.links))
            .map(|note| note.id)
            .collect()
    }

    /// Every note that is linked with `id`, as seen from there.
    pub fn linked_with(&self, id: NoteId) -> &[LinkedNote] {
        self.links.linked_with(id)
    }

    /// The note that a link in the text of `source` leads to.
    pub fn find_linked(&self, target: &LinkTarget, source: NoteId) -> FoundNote {
        self.links.find(target, source, &self.notes)
    }

    /// Changes whenever [`Self::find_linked`] may answer something else than before.
    pub fn links_version(&self) -> u64 {
        self.links.version()
    }

    /// How many notes `filter` shows when nothing is searched.
    pub fn count(&self, filter: &CategoryFilter) -> usize {
        self.notes
            .iter()
            .filter(|note| filter.matches(note))
            .count()
    }

    // ----- Notes ---------------------------------------------------------

    /// Creates and persists a note.
    pub fn create_note(&mut self, body: &str, category: &str, color: NoteColor) -> Result<Note> {
        self.ensure_writable()?;
        let mut note = Note::new(body);
        note.category = normalized_category(category)?;
        note.color = color;
        self.store.save(&note)?;
        if !note.category.is_empty() {
            self.refresh_categories()?;
        }
        self.insert_sorted(note.clone());
        self.refresh_tags();
        self.refresh_links();
        Ok(note)
    }

    /// Replaces the body, bumping `updated_at`. `Ok(false)` if unchanged.
    pub fn update_body(&mut self, id: NoteId, body: &str) -> Result<bool> {
        self.modify(id, |note| {
            if note.body == body {
                return false;
            }
            note.set_body(body);
            true
        })
    }

    /// Gives a note the text of its version from `saved_at`. `Ok(false)` if
    /// it has that text already.
    ///
    /// Text still waiting to be saved goes first: it becomes a version too,
    /// instead of replacing the restored text once the store takes it.
    pub fn restore_version(&mut self, id: NoteId, saved_at: DateTime<Utc>) -> Result<bool> {
        self.ensure_writable()?;
        let saved = self.save_pending();
        let (stored, restored) = self
            .store
            .restore_version::<CoreError>(id, saved_at, |_| Ok(()))?;
        Ok(self.cache_stored(stored) || restored || saved)
    }

    /// Sets or (with `None` / a blank string) clears the title override.
    pub fn update_title(&mut self, id: NoteId, title_override: Option<&str>) -> Result<bool> {
        let title = title_override
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .map(str::to_owned);
        self.modify(id, |note| {
            if note.title_override == title {
                return false;
            }
            note.title_override.clone_from(&title);
            note.touch();
            true
        })
    }

    pub fn set_color(&mut self, id: NoteId, color: NoteColor) -> Result<bool> {
        self.modify(id, |note| replace(&mut note.color, color))
    }

    /// Files the note under `category` (`""` for uncategorized). Filing is
    /// not an edit, so `updated_at` is kept.
    pub fn set_category(&mut self, id: NoteId, category: &str) -> Result<bool> {
        let category = normalized_category(category)?;
        let changed = self.modify(id, |note| replace(&mut note.category, category.clone()))?;
        if changed {
            self.refresh_categories()?;
        }
        Ok(changed)
    }

    pub fn set_pinned(&mut self, id: NoteId, pinned: bool) -> Result<bool> {
        self.modify(id, |note| replace(&mut note.pinned, pinned))
    }

    pub fn toggle_pinned(&mut self, id: NoteId) -> Result<bool> {
        let pinned = self.require(id)?.pinned;
        self.set_pinned(id, !pinned)
    }

    /// Links `source` to `target`. Links are not part of the text, so
    /// `updated_at` is kept.
    pub fn link_notes(&mut self, source: NoteId, target: NoteId) -> Result<bool> {
        self.require(target)?;
        let gone = self.deleted_targets(source)?;
        // Says what is wrong before the store is asked: `modify` cannot.
        let mut preview = self.require(source)?.clone();
        preview.forget_links(|id| gone.contains(&id));
        preview.link_to(target, None)?;
        self.modify(source, |note| {
            note.forget_links(|id| gone.contains(&id));
            note.link_to(target, None).unwrap_or(false)
        })
    }

    pub fn unlink_notes(&mut self, source: NoteId, target: NoteId) -> Result<bool> {
        let gone = self.deleted_targets(source)?;
        self.modify(source, |note| {
            note.forget_links(|id| gone.contains(&id));
            note.unlink_from(target)
        })
    }

    /// The notes that `source` links to and that no longer exist. One that merely
    /// cannot be read, or has not been seen here yet, does exist.
    fn deleted_targets(&self, source: NoteId) -> Result<Vec<NoteId>> {
        let links = &self.require(source)?.links;
        let is_deleted = |id: &NoteId| {
            self.note(*id).is_none()
                && matches!(self.store.load(*id), Err(CoreError::NoteNotFound(_)))
        };
        let targets = links.iter().map(|link| link.target);
        Ok(targets.filter(is_deleted).collect())
    }

    /// While the store is busy the flag is kept and written by
    /// [`Self::save_pending`]; the error is still returned.
    pub fn set_tile_open(&mut self, id: NoteId, open: bool) -> Result<bool> {
        self.pending.drop_tile_open(id);
        let result = self.modify(id, |note| replace(&mut note.tile_open, open));
        if matches!(
            result,
            Err(CoreError::DataDirBusy | CoreError::DataDirLocked(_))
        ) {
            self.pending.keep_tile_open(id, open);
        }
        result
    }

    pub fn set_shaded(&mut self, id: NoteId, shaded: bool) -> Result<bool> {
        self.modify(id, |note| replace(&mut note.shaded, shaded))
    }

    /// Sets the note's presentation kind and always-on-top flag together,
    /// so a layer change is one write.
    pub fn set_layer(&mut self, id: NoteId, kind: NoteKind, on_top: bool) -> Result<bool> {
        self.modify(id, |note| {
            let kind_changed = replace(&mut note.kind, kind);
            replace(&mut note.always_on_top, on_top) | kind_changed
        })
    }

    /// Stores window geometry (sanitized, so it always round-trips as JSON).
    pub fn update_geometry(&mut self, id: NoteId, geometry: NoteGeometry) -> Result<bool> {
        let geometry = geometry.sanitized();
        self.modify(id, |note| replace(&mut note.geometry, geometry))
    }

    /// Toggles the `task_index`-th task checkbox when the note on disk still
    /// matches `shown_body`; see
    /// [`floret_core::markdown::toggle_task_checkbox`]. `Ok(false)` if the
    /// note changed elsewhere or has no such task.
    pub fn toggle_task(&mut self, id: NoteId, task_index: usize, shown_body: &str) -> Result<bool> {
        self.modify(id, |note| {
            if note.body != shown_body {
                return false;
            }
            match floret_core::markdown::toggle_task_checkbox(&note.body, task_index) {
                Some(body) => {
                    note.set_body(body);
                    true
                }
                None => false,
            }
        })
    }

    pub fn delete_note(&mut self, id: NoteId, mode: DeleteMode) -> Result<()> {
        self.ensure_writable()?;
        self.store.delete(id, mode)?;
        self.forget_note(id);
        Ok(())
    }

    /// Permanently deletes a note nobody wrote anything in; `Ok(false)` if it
    /// has text or a title. The note on disk decides, not the cache, so text
    /// another process just added is never deleted.
    pub fn delete_note_if_blank(&mut self, id: NoteId) -> Result<bool> {
        if self.pending.has_body(id) || !self.require(id)?.is_blank() {
            return Ok(false);
        }
        self.ensure_writable()?;
        let deleted = self.store.delete_if(id, DeleteMode::Permanent, |stored| {
            if stored.is_blank() {
                Ok(())
            } else {
                Err(BlankDeleteError::HasContent)
            }
        });
        match deleted {
            Ok(()) => {
                self.forget_note(id);
                Ok(true)
            }
            Err(BlankDeleteError::HasContent) => Ok(false),
            Err(BlankDeleteError::Store(error)) => Err(error),
        }
    }

    // ----- Pending changes -----------------------------------------------

    /// Keeps `body`, which could not be saved, until [`Self::save_pending`]
    /// can write it or an editor takes it back. `false` if the note is gone:
    /// a deleted note is never brought back by leftover text.
    pub fn keep_unsaved_body(&mut self, id: NoteId, body: String) -> bool {
        let exists = self.note(id).is_some();
        if exists {
            self.pending.keep_body(id, body);
        }
        exists
    }

    /// Hands unsaved text to an editor that opens the note.
    pub fn take_unsaved_body(&mut self, id: NoteId) -> Option<String> {
        self.pending.take_body(id)
    }

    /// Whether a save would go ahead at once; see
    /// [`FsNoteStore::accepts_writes`].
    pub fn accepts_writes(&self) -> bool {
        !self.read_only && self.store.accepts_writes()
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Tries to write every pending change and reports whether the library
    /// changed. What fails again stays pending; what belongs to a deleted
    /// note is dropped.
    pub fn save_pending(&mut self) -> bool {
        let (bodies, tiles) = self.pending.drain();
        let mut changed = false;
        for (id, body) in bodies {
            match self.update_body(id, &body) {
                Ok(written) => changed |= written,
                Err(CoreError::NoteNotFound(_)) => {
                    tracing::warn!(%id, "dropping unsaved text of a deleted note");
                }
                Err(error) => {
                    tracing::debug!(%id, %error, "unsaved text still cannot be written");
                    self.pending.keep_body(id, body);
                }
            }
        }
        for (id, open) in tiles {
            match self.set_tile_open(id, open) {
                Ok(written) => changed |= written,
                // Kept again by `set_tile_open` if the store is still busy.
                Err(error) => tracing::debug!(%id, %error, "tile state not saved"),
            }
        }
        changed
    }

    /// Takes over what `previous` could not save, for notes this library has
    /// too (moving the data folder copies them with their ids).
    pub fn adopt_pending(&mut self, previous: &mut Self) {
        let (bodies, tiles) = previous.pending.drain();
        for (id, body) in bodies {
            if !self.keep_unsaved_body(id, body) {
                tracing::warn!(%id, "dropping unsaved text of a note in another data folder");
            }
        }
        for (id, open) in tiles {
            if self.note(id).is_some() {
                self.pending.keep_tile_open(id, open);
            }
        }
    }

    // ----- Categories ----------------------------------------------------

    pub fn create_category(&mut self, name: &str) -> Result<CategoryName> {
        self.ensure_writable()?;
        let name = self.store.create_category(name)?;
        self.refresh_categories()?;
        Ok(name)
    }

    /// Renames a category and moves its notes along; returns how many moved.
    pub fn rename_category(&mut self, old: &str, new: &str) -> Result<usize> {
        self.ensure_writable()?;
        let new_name = CategoryName::new(new)?;
        let old = old.trim();
        let moved = self.store.rename_category(old, new_name.as_str())?;
        self.recategorize_cached(old, new_name.as_str());
        self.refresh_categories()?;
        Ok(moved)
    }

    /// Deletes a category; its notes become uncategorized.
    pub fn delete_category(&mut self, name: &str) -> Result<usize> {
        self.ensure_writable()?;
        let name = name.trim();
        let moved = self.store.delete_category(name)?;
        self.recategorize_cached(name, "");
        self.refresh_categories()?;
        Ok(moved)
    }

    // ----- Files ---------------------------------------------------------

    pub fn import_markdown_file(&mut self, path: &Path, category: &str) -> Result<Note> {
        self.ensure_writable()?;
        let note = self.store.import_markdown_file(path, category)?;
        if !note.category.is_empty() {
            self.refresh_categories()?;
        }
        self.insert_sorted(note.clone());
        self.refresh_tags();
        self.refresh_links();
        Ok(note)
    }

    pub fn export_markdown_file(&self, id: NoteId, dest: &Path) -> Result<()> {
        self.store.export_markdown_file(id, dest)
    }

    /// Stores image bytes; returns the Markdown-ready `images/<file>` path.
    pub fn save_image_bytes(&self, bytes: &[u8], ext: &str) -> Result<String> {
        self.ensure_writable()?;
        self.store.save_image_bytes(bytes, ext)
    }

    // ----- Internals -----------------------------------------------------

    fn ensure_writable(&self) -> Result<()> {
        if self.read_only {
            Err(CoreError::DataDirBusy)
        } else {
            Ok(())
        }
    }

    fn require(&self, id: NoteId) -> Result<&Note> {
        self.note(id).ok_or(CoreError::NoteNotFound(id))
    }

    fn forget_note(&mut self, id: NoteId) {
        self.notes.retain(|note| note.id != id);
        self.pending.drop_note(id);
        self.refresh_tags();
        self.refresh_links();
    }

    /// Applies `change` to the note *as stored on disk*, under the store's
    /// exclusive lock ([`FsNoteStore::update_note`]), then caches the result.
    ///
    /// The cache may be stale: another process may have changed or deleted the
    /// note since the last reload. Saving the cached copy would revert those
    /// changes or resurrect the note; applying the field-level `change` to the
    /// stored note keeps them. `change` first runs on the cached copy so a
    /// no-op never touches the disk (and succeeds while read-only). It must
    /// not call back into the store: the store lock is not reentrant.
    ///
    /// A note deleted elsewhere is an error and stays cached: the caller
    /// answers with [`Self::reload`], which then sees the deletion as a change
    /// and can close the note's windows.
    fn modify(&mut self, id: NoteId, change: impl Fn(&mut Note) -> bool) -> Result<bool> {
        let index = self
            .notes
            .iter()
            .position(|note| note.id == id)
            .ok_or(CoreError::NoteNotFound(id))?;
        let mut preview = self.notes[index].clone();
        if !change(&mut preview) {
            return Ok(false);
        }
        self.ensure_writable()?;
        let (stored, written) = self
            .store
            .update_note(id, |stored| Ok::<_, CoreError>(change(stored)))?;
        Ok(self.cache_stored(stored) || written)
    }

    /// Replaces the cached copy of a note with `stored`, as just read from or
    /// written to disk, and reports whether they differed.
    fn cache_stored(&mut self, stored: Note) -> bool {
        let previous = self
            .notes
            .iter()
            .position(|note| note.id == stored.id)
            .map(|index| self.notes.remove(index));
        let changed = previous.as_ref() != Some(&stored);
        let body_changed = previous.is_none_or(|previous| previous.body != stored.body);
        self.insert_sorted(stored);
        if body_changed {
            self.refresh_tags();
        }
        if changed {
            self.refresh_links();
        }
        changed
    }

    fn insert_sorted(&mut self, note: Note) {
        let index = self
            .notes
            .partition_point(|existing| display_order(existing, &note).is_lt());
        self.notes.insert(index, note);
    }

    fn recategorize_cached(&mut self, from: &str, to: &str) {
        for note in &mut self.notes {
            if note.category == from {
                to.clone_into(&mut note.category);
            }
        }
        // Of several notes with the same title, one in the same category is meant.
        self.refresh_links();
    }

    fn refresh_categories(&mut self) -> Result<()> {
        self.categories = self.store.list_categories()?;
        Ok(())
    }

    fn refresh_tags(&mut self) {
        self.tags = collect_tags(&self.notes);
    }

    fn refresh_links(&mut self) {
        self.links.update(&self.notes);
    }
}

/// Why [`NoteLibrary::delete_note_if_blank`] left the note alone.
enum BlankDeleteError {
    HasContent,
    Store(CoreError),
}

impl From<CoreError> for BlankDeleteError {
    fn from(error: CoreError) -> Self {
        Self::Store(error)
    }
}

/// `""` for blank input, else the validated, trimmed name.
fn normalized_category(raw: &str) -> Result<String> {
    if raw.trim().is_empty() {
        Ok(String::new())
    } else {
        CategoryName::new(raw).map(CategoryName::into_string)
    }
}

/// Assigns `value` and reports whether that changed anything.
fn replace<T: PartialEq>(slot: &mut T, value: T) -> bool {
    if *slot == value {
        false
    } else {
        *slot = value;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn library() -> (tempfile::TempDir, NoteLibrary) {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = FsNoteStore::open(dir.path().join("data")).expect("open store");
        (dir, NoteLibrary::load(store).expect("load"))
    }

    fn reloaded(library: &NoteLibrary) -> NoteLibrary {
        let store = FsNoteStore::open(library.store().data_dir()).expect("reopen");
        NoteLibrary::load(store).expect("reload")
    }

    #[test]
    fn created_notes_persist_and_sort_newest_first() {
        let (_dir, mut library) = library();
        let first = library
            .create_note("# First", "", NoteColor::Blue)
            .expect("create");
        let second = library
            .create_note("# Second", "Work", NoteColor::Pink)
            .expect("create");

        let ids: Vec<_> = library.notes().iter().map(|n| n.id).collect();
        assert_eq!(ids, vec![second.id, first.id]);
        assert_eq!(library.categories()[0].as_str(), "Work");

        let disk = reloaded(&library);
        assert_eq!(disk.notes(), library.notes());
        assert_eq!(
            disk.note(second.id).expect("on disk").color,
            NoteColor::Pink
        );
    }

    #[test]
    fn read_only_library_refuses_every_write_and_leaves_disk_alone() {
        let (dir, mut library) = library();
        let note = library
            .create_note("- [ ] task", "Work", NoteColor::Yellow)
            .expect("create");
        let src = dir.path().join("import.md");
        std::fs::write(&src, "imported").expect("write");

        library.set_read_only(true);
        let busy = |result: Result<()>| matches!(result, Err(CoreError::DataDirBusy));
        assert!(busy(
            library.create_note("x", "", NoteColor::Blue).map(drop)
        ));
        assert!(busy(library.update_body(note.id, "changed").map(drop)));
        assert!(busy(library.update_title(note.id, Some("T")).map(drop)));
        assert!(busy(library.set_color(note.id, NoteColor::Pink).map(drop)));
        assert!(busy(library.set_category(note.id, "Home").map(drop)));
        assert!(busy(library.toggle_pinned(note.id).map(drop)));
        assert!(busy(library.set_tile_open(note.id, true).map(drop)));
        assert!(busy(library.set_shaded(note.id, true).map(drop)));
        assert!(busy(
            library.set_layer(note.id, NoteKind::Tile, false).map(drop)
        ));
        assert!(busy(
            library.toggle_task(note.id, 0, "- [ ] task").map(drop)
        ));
        assert!(busy(library.delete_note(note.id, DeleteMode::Permanent)));
        assert!(busy(library.create_category("New").map(drop)));
        assert!(busy(library.rename_category("Work", "Job").map(drop)));
        assert!(busy(library.delete_category("Work").map(drop)));
        assert!(busy(library.import_markdown_file(&src, "").map(drop)));
        assert!(busy(library.save_image_bytes(b"png", "png").map(drop)));
        // No-op changes and reads keep working.
        assert!(!library.update_body(note.id, "- [ ] task").expect("no-op"));
        let dest = dir.path().join("export.md");
        library
            .export_markdown_file(note.id, &dest)
            .expect("export");

        let disk = reloaded(&library);
        assert_eq!(
            disk.notes(),
            std::slice::from_ref(&note),
            "nothing changed on disk"
        );
        assert_eq!(disk.categories().len(), 1);

        library.set_read_only(false);
        assert!(
            library
                .update_body(note.id, "changed")
                .expect("writable again")
        );
    }

    #[test]
    fn body_edits_are_written_through_and_resort() {
        let (_dir, mut library) = library();
        let older = library
            .create_note("old", "", NoteColor::Yellow)
            .expect("create");
        let newer = library
            .create_note("new", "", NoteColor::Yellow)
            .expect("create");
        assert_eq!(library.notes()[0].id, newer.id);

        assert!(
            library
                .update_body(older.id, "old, edited")
                .expect("update")
        );
        assert_eq!(library.notes()[0].id, older.id, "edited note moves to top");
        assert!(
            !library.update_body(older.id, "old, edited").expect("noop"),
            "unchanged bodies are not rewritten"
        );
        assert_eq!(
            reloaded(&library).note(older.id).expect("on disk").body,
            "old, edited"
        );
    }

    #[test]
    fn pinning_and_metadata_do_not_touch_updated_at() {
        let (_dir, mut library) = library();
        let a = library
            .create_note("a", "", NoteColor::Yellow)
            .expect("create");
        let b = library
            .create_note("b", "", NoteColor::Yellow)
            .expect("create");
        let stamp = library.note(a.id).expect("a").updated_at;

        assert!(library.toggle_pinned(a.id).expect("pin"));
        assert_eq!(library.notes()[0].id, a.id, "pinned notes come first");
        assert!(library.set_color(a.id, NoteColor::Green).expect("color"));
        assert!(library.set_tile_open(a.id, true).expect("tile"));
        assert!(library.set_shaded(a.id, true).expect("shade"));
        assert_eq!(library.note(a.id).expect("a").updated_at, stamp);
        assert!(library.toggle_pinned(a.id).expect("unpin"));
        assert_eq!(library.notes()[0].id, b.id);
    }

    #[test]
    fn title_override_is_trimmed_and_blank_clears_it() {
        let (_dir, mut library) = library();
        let note = library
            .create_note("# Derived", "", NoteColor::Yellow)
            .expect("create");
        assert!(
            library
                .update_title(note.id, Some("  Custom "))
                .expect("set")
        );
        assert_eq!(
            library
                .note(note.id)
                .expect("note")
                .title_override
                .as_deref(),
            Some("Custom")
        );
        assert!(library.update_title(note.id, Some("   ")).expect("clear"));
        assert_eq!(library.note(note.id).expect("note").title_override, None);
        assert!(!library.update_title(note.id, None).expect("noop"));
    }

    #[test]
    fn toggling_tasks_flips_the_checkbox() {
        let (_dir, mut library) = library();
        let note = library
            .create_note("- [ ] one\n- [x] two\n", "", NoteColor::Yellow)
            .expect("create");
        assert!(
            library
                .toggle_task(note.id, 0, "- [ ] one\n- [x] two\n")
                .expect("toggle")
        );
        assert!(
            library
                .toggle_task(note.id, 1, "- [x] one\n- [x] two\n")
                .expect("toggle")
        );
        assert_eq!(
            library.note(note.id).expect("note").body,
            "- [x] one\n- [ ] two\n"
        );
        assert!(
            !library
                .toggle_task(note.id, 7, "- [x] one\n- [ ] two\n")
                .expect("no such task")
        );
    }

    #[test]
    fn metadata_changes_merge_onto_edits_made_elsewhere() {
        let (_dir, mut library) = library();
        let note = library
            .create_note("# Before", "", NoteColor::Yellow)
            .expect("create");

        // Another process (e.g. `floret-cli`) edits the body on disk.
        let other_store = FsNoteStore::open(library.store().data_dir()).expect("open other");
        other_store
            .update_note::<CoreError>(note.id, |stored| {
                stored.set_body("# Updated by CLI");
                Ok(true)
            })
            .expect("cli edit");

        // The GUI still has a stale cache and updates only geometry.
        let moved = NoteGeometry {
            x: 120.0,
            y: 80.0,
            width: 320.0,
            height: 240.0,
        };
        assert!(library.update_geometry(note.id, moved).expect("geometry"));

        let cached = library.note(note.id).expect("cached");
        assert_eq!(cached.body, "# Updated by CLI");
        assert_eq!(cached.geometry, moved);

        let disk = other_store.load(note.id).expect("disk");
        assert_eq!(disk.body, "# Updated by CLI");
        assert_eq!(disk.geometry, moved);
    }

    #[test]
    fn a_note_deleted_elsewhere_is_not_resurrected() {
        let (_dir, mut library) = library();
        let note = library
            .create_note("# Ephemeral", "", NoteColor::Yellow)
            .expect("create");

        let other_store = FsNoteStore::open(library.store().data_dir()).expect("open other");
        other_store
            .delete(note.id, DeleteMode::Permanent)
            .expect("cli delete");

        assert!(matches!(
            library.set_color(note.id, NoteColor::Blue),
            Err(CoreError::NoteNotFound(id)) if id == note.id
        ));
        assert!(
            !other_store.note_path(note.id).exists(),
            "never resurrected on disk"
        );
        // The state layer reloads on this error and must learn that something
        // changed, or the note's tile and editor would stay open.
        assert!(
            library.reload().expect("reload"),
            "the deletion is a change"
        );
        assert!(library.note(note.id).is_none());
    }

    #[test]
    fn text_that_cannot_be_saved_is_kept_and_written_later() {
        let (_dir, mut library) = library();
        let note = library
            .create_note("before", "", NoteColor::Yellow)
            .expect("create");

        library.set_read_only(true);
        assert!(library.update_body(note.id, "typed").is_err());
        assert!(library.keep_unsaved_body(note.id, "typed".to_owned()));
        assert!(!library.save_pending(), "still read-only");
        assert!(library.has_pending(), "a failed attempt keeps the text");

        library.set_read_only(false);
        assert!(library.save_pending());
        assert!(!library.has_pending());
        assert_eq!(
            reloaded(&library).note(note.id).expect("note").body,
            "typed"
        );
    }

    #[test]
    fn an_editor_takes_unsaved_text_back() {
        let (_dir, mut library) = library();
        let note = library
            .create_note("before", "", NoteColor::Yellow)
            .expect("create");
        assert!(library.keep_unsaved_body(note.id, "typed".to_owned()));
        assert_eq!(library.take_unsaved_body(note.id).as_deref(), Some("typed"));
        assert!(!library.has_pending(), "the editor owns it now");
        assert_eq!(library.take_unsaved_body(note.id), None);
    }

    #[test]
    fn unsaved_text_never_resurrects_a_deleted_note() {
        let (_dir, mut library) = library();
        let mut create = || {
            library
                .create_note("before", "", NoteColor::Yellow)
                .expect("create")
                .id
        };
        let (here, elsewhere) = (create(), create());
        assert!(library.keep_unsaved_body(here, "typed".to_owned()));
        assert!(library.keep_unsaved_body(elsewhere, "typed".to_owned()));

        library
            .delete_note(here, DeleteMode::Permanent)
            .expect("delete");
        assert!(!library.keep_unsaved_body(here, "typed".to_owned()));

        let other_store = FsNoteStore::open(library.store().data_dir()).expect("open other");
        other_store
            .delete(elsewhere, DeleteMode::Permanent)
            .expect("cli delete");
        assert!(!library.save_pending());
        assert!(!library.has_pending());
        assert!(reloaded(&library).notes().is_empty());
    }

    #[test]
    fn pending_changes_follow_the_notes_into_a_moved_library() {
        let (dir, mut library) = library();
        let note = library
            .create_note("before", "", NoteColor::Yellow)
            .expect("create");
        library.set_tile_open(note.id, true).expect("open");
        let target = dir.path().join("moved");
        floret_core::storage::migrate_data_dir(library.store().data_dir(), &target)
            .expect("migrate");
        let added_after_the_copy = library
            .create_note("not copied", "", NoteColor::Yellow)
            .expect("create");

        library.set_read_only(true);
        assert!(library.keep_unsaved_body(note.id, "typed".to_owned()));
        assert!(library.keep_unsaved_body(added_after_the_copy.id, "lost".to_owned()));
        assert!(matches!(
            library.set_tile_open(note.id, false),
            Err(CoreError::DataDirBusy)
        ));

        let store = FsNoteStore::open(&target).expect("open target");
        let mut moved = NoteLibrary::load(store).expect("load target");
        moved.adopt_pending(&mut library);
        assert!(!library.has_pending());
        assert!(moved.save_pending());
        let stored = reloaded(&moved).note(note.id).expect("note").clone();
        assert_eq!(stored.body, "typed");
        assert!(!stored.tile_open, "closed while the folder was moving");
        assert_eq!(moved.notes().len(), 1);
    }

    #[test]
    fn the_latest_tile_state_wins() {
        let (_dir, mut library) = library();
        let note = library
            .create_note("x", "", NoteColor::Yellow)
            .expect("create");
        library.set_read_only(true);
        assert!(library.set_tile_open(note.id, true).is_err());
        assert!(library.has_pending());
        // Closed again before the store became writable: nothing to write.
        assert!(!library.set_tile_open(note.id, false).expect("no-op"));
        assert!(!library.has_pending());
    }

    #[test]
    fn only_blank_notes_are_discarded() {
        let (_dir, mut library) = library();
        let mut create = |body: &str| {
            library
                .create_note(body, "", NoteColor::Yellow)
                .expect("create")
                .id
        };
        let blank = create(" \n");
        let written = create("text");
        let titled = create("");
        let edited_elsewhere = create("");
        let unsaved = create("");
        library
            .update_title(titled, Some("Title"))
            .expect("set title");
        let other_store = FsNoteStore::open(library.store().data_dir()).expect("open other");
        other_store
            .update_note::<CoreError>(edited_elsewhere, |stored| {
                stored.set_body("from the CLI");
                Ok(true)
            })
            .expect("cli edit");
        assert!(library.keep_unsaved_body(unsaved, "typed".to_owned()));

        assert!(library.delete_note_if_blank(blank).expect("blank"));
        assert!(library.note(blank).is_none());
        for kept in [written, titled, edited_elsewhere, unsaved] {
            assert!(!library.delete_note_if_blank(kept).expect("kept"));
            assert!(other_store.load(kept).is_ok());
        }
    }

    #[test]
    fn task_toggle_refuses_a_body_changed_elsewhere() {
        let (_dir, mut library) = library();
        let initial = "- [ ] first\n- [ ] second\n";
        let note = library
            .create_note(initial, "", NoteColor::Yellow)
            .expect("create");

        let other_store = FsNoteStore::open(library.store().data_dir()).expect("open other");
        other_store
            .update_note::<CoreError>(note.id, |stored| {
                stored.set_body("- [ ] inserted\n- [ ] first\n- [ ] second\n");
                Ok(true)
            })
            .expect("cli edit");

        // The task index was for `initial`, not the inserted list on disk:
        // the toggle must not flip the wrong checkbox, and the cache catches up.
        assert!(
            library
                .toggle_task(note.id, 0, initial)
                .expect("stale click returns updated cache state")
        );
        let expected = "- [ ] inserted\n- [ ] first\n- [ ] second\n";
        assert_eq!(other_store.load(note.id).expect("disk").body, expected);
        assert_eq!(library.note(note.id).expect("cache").body, expected);
    }

    #[test]
    fn invalid_category_is_rejected_without_touching_the_cache() {
        let (_dir, mut library) = library();
        let note = library
            .create_note("x", "", NoteColor::Yellow)
            .expect("create");
        assert!(matches!(
            library.set_category(note.id, "a/b"),
            Err(CoreError::InvalidCategory(_))
        ));
        assert!(library.note(note.id).expect("note").is_uncategorized());
        assert!(library.create_note("y", "../x", NoteColor::Yellow).is_err());
    }

    #[test]
    fn category_lifecycle_moves_notes() {
        let (_dir, mut library) = library();
        library.create_category("Ideas").expect("create");
        let note = library
            .create_note("x", "Ideas", NoteColor::Yellow)
            .expect("create");
        assert_eq!(library.count(&CategoryFilter::Named("Ideas".into())), 1);

        assert_eq!(
            library.rename_category("Ideas", "Plans").expect("rename"),
            1
        );
        assert_eq!(library.note(note.id).expect("note").category, "Plans");
        assert_eq!(
            library
                .categories()
                .iter()
                .map(CategoryName::as_str)
                .collect::<Vec<_>>(),
            vec!["Plans"]
        );

        assert_eq!(library.delete_category("Plans").expect("delete"), 1);
        assert!(library.note(note.id).expect("note").is_uncategorized());
        assert!(library.categories().is_empty());
        assert_eq!(reloaded(&library).notes(), library.notes());
    }

    #[test]
    fn search_respects_filters_and_order() {
        let (_dir, mut library) = library();
        let work = library
            .create_note("quarterly report", "Work", NoteColor::Yellow)
            .expect("create");
        let home = library
            .create_note("quarterly taxes", "", NoteColor::Yellow)
            .expect("create");

        assert_eq!(
            library.search_ids("quarterly", &CategoryFilter::All),
            vec![home.id, work.id]
        );
        assert_eq!(
            library.search_ids("", &CategoryFilter::Uncategorized),
            vec![home.id]
        );
        assert_eq!(
            library.search_ids("REPORT", &CategoryFilter::Named("Work".into())),
            vec![work.id]
        );
        assert_eq!(
            CategoryFilter::Named("Work".into()).category_for_new_note(),
            "Work"
        );
        assert_eq!(CategoryFilter::Uncategorized.category_for_new_note(), "");
    }

    #[test]
    fn structured_search_and_tag_counts_track_mutations() {
        let (_dir, mut library) = library();
        let rust_open = library
            .create_note(
                "# Sprint #rust #work\n\n- [ ] finish parser",
                "Work",
                NoteColor::Blue,
            )
            .expect("create");
        let rust_done = library
            .create_note(
                "---\ntags: [Rust, alpha]\n---\n\n- [x] shipped",
                "",
                NoteColor::Gray,
            )
            .expect("create");
        library.set_pinned(rust_open.id, true).expect("pin");

        assert_eq!(
            library.tags(),
            vec![
                ("rust".to_owned(), 2),
                ("alpha".to_owned(), 1),
                ("work".to_owned(), 1),
            ]
        );
        assert_eq!(
            library.search_ids("#rust -color:gray", &CategoryFilter::All),
            vec![rust_open.id]
        );
        assert_eq!(
            library.search_ids("is:pinned has:open", &CategoryFilter::All),
            vec![rust_open.id]
        );
        assert_eq!(
            library.search_ids("has:done -#work", &CategoryFilter::All),
            vec![rust_done.id]
        );

        library
            .update_body(rust_done.id, "updated #beta")
            .expect("update");
        assert_eq!(
            library.tags(),
            vec![
                ("beta".to_owned(), 1),
                ("rust".to_owned(), 1),
                ("work".to_owned(), 1),
            ]
        );

        library
            .delete_note(rust_open.id, DeleteMode::Permanent)
            .expect("delete");
        assert_eq!(library.tags(), vec![("beta".to_owned(), 1)]);
    }

    #[test]
    fn import_export_and_delete() {
        let (dir, mut library) = library();
        let source = dir.path().join("Groceries.md");
        std::fs::write(&source, "- milk\n").expect("write");

        let note = library.import_markdown_file(&source, "").expect("import");
        assert_eq!(library.notes()[0].id, note.id);

        let dest = dir.path().join("out").join("export.md");
        library
            .export_markdown_file(note.id, &dest)
            .expect("export");
        assert_eq!(std::fs::read_to_string(&dest).expect("read"), "- milk\n");

        library
            .delete_note(note.id, DeleteMode::Permanent)
            .expect("delete");
        assert!(library.note(note.id).is_none());
        assert!(matches!(
            library.update_body(note.id, "x"),
            Err(CoreError::NoteNotFound(_))
        ));
    }

    #[test]
    fn geometry_is_sanitized_before_saving() {
        let (_dir, mut library) = library();
        let note = library
            .create_note("x", "", NoteColor::Yellow)
            .expect("create");
        let broken = NoteGeometry {
            x: f32::NAN,
            y: 10.0,
            width: -1.0,
            height: 200.0,
        };
        assert!(library.update_geometry(note.id, broken).expect("save"));
        let stored = reloaded(&library).note(note.id).expect("note").geometry;
        assert_eq!(stored, broken.sanitized());
    }

    #[test]
    fn tile_state_round_trips_through_the_store() {
        let (_dir, mut library) = library();
        let note = library
            .create_note("x", "", NoteColor::Yellow)
            .expect("create");
        let geometry = NoteGeometry {
            x: -40.0,
            y: 12.5,
            width: 260.0,
            height: 180.0,
        };
        assert!(library.set_tile_open(note.id, true).expect("open"));
        assert!(library.set_shaded(note.id, true).expect("shade"));
        assert!(
            !library.set_shaded(note.id, true).expect("unchanged"),
            "an unchanged shade flag is not a write"
        );
        assert!(
            library
                .update_geometry(note.id, geometry)
                .expect("geometry")
        );
        assert!(
            library
                .set_layer(note.id, NoteKind::Tile, false)
                .expect("layer")
        );
        assert!(
            !library
                .set_layer(note.id, NoteKind::Tile, false)
                .expect("unchanged"),
            "an unchanged layer is not a write"
        );

        let disk = reloaded(&library);
        let stored = disk.note(note.id).expect("note");
        assert!(stored.tile_open);
        assert!(stored.shaded);
        assert_eq!(stored.geometry, geometry);
        assert_eq!(stored.kind, NoteKind::Tile);
        assert!(!stored.always_on_top);

        assert!(
            library
                .set_layer(note.id, NoteKind::Sticky, true)
                .expect("on top")
        );
        let stored = reloaded(&library).note(note.id).expect("note").clone();
        assert_eq!(
            (stored.kind, stored.always_on_top),
            (NoteKind::Sticky, true)
        );
    }

    #[test]
    fn reload_keeps_a_note_that_is_only_unreadable() {
        let (_dir, mut library) = library();
        let note = library
            .create_note("# Local #tag", "", NoteColor::Yellow)
            .expect("create");
        let path = library.store().note_path(note.id);

        // Another program saved it as UTF-16.
        std::fs::write(&path, b"\xff\xfeb\0a\0d\0").expect("write");
        assert!(!library.reload().expect("reload"));
        assert_eq!(library.note(note.id), Some(&note), "as last seen");
        assert!(
            library.update_body(note.id, "typed here").is_err(),
            "an undecodable file is never overwritten"
        );

        // A deleted one does go away.
        std::fs::remove_file(&path).expect("delete");
        assert!(library.reload().expect("reload"));
        assert_eq!(library.note(note.id), None);
    }

    #[test]
    fn reload_reports_whether_anything_changed_on_disk() {
        let (_dir, mut library) = library();
        let note = library
            .create_note("# Local", "", NoteColor::Yellow)
            .expect("create");
        assert!(
            !library.reload().expect("reload after self-write"),
            "self-writes leave disk identical to cache"
        );

        let other = FsNoteStore::open(library.store().data_dir()).expect("open other");
        other
            .update_note::<CoreError>(note.id, |stored| {
                stored.set_body("# Edited externally");
                Ok(true)
            })
            .expect("external edit");

        assert!(
            library.reload().expect("reload after external edit"),
            "external change is detected"
        );
        assert_eq!(
            library.note(note.id).expect("note").body,
            "# Edited externally"
        );
        assert!(
            !library.reload().expect("second reload"),
            "subsequent reload with no further changes is a no-op"
        );
    }
}
