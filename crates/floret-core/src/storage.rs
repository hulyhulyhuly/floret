//! Persistence primitives: directory layout, crash-safe writes and the
//! [`NoteStore`] contract implemented by concrete backends.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use crate::error::{CoreError, Result};
use crate::model::{Note, NoteId};

/// Resolved on-disk locations for configuration and user data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppDirs {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
}

impl AppDirs {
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
        self.data_dir.join("notes")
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
// operation above leaves the map consistent, so recovering the guard is sound.
fn read_lock<T>(lock: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    lock.read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn write_lock<T>(lock: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    lock.write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Writes `bytes` to `path` atomically: readers observe either the old or the
/// new content, never a torn file, even if the process dies mid-write.
///
/// The temp file lives in the destination directory so the final rename never
/// crosses filesystems.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir).map_err(|e| CoreError::io(dir, e))?;

    let mut tmp = tempfile::Builder::new()
        .prefix(".floret-")
        .suffix(".tmp")
        .tempfile_in(dir)
        .map_err(|e| CoreError::io(dir, e))?;
    tmp.write_all(bytes)
        .map_err(|e| CoreError::io(tmp.path(), e))?;
    tmp.as_file()
        .sync_all()
        .map_err(|e| CoreError::io(tmp.path(), e))?;
    tmp.persist(path)
        .map_err(|e| CoreError::io(path, e.error))?;
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn permanent_remove_deletes_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("gone.md");
        std::fs::write(&target, "x").expect("write");

        remove_file(&target, DeleteMode::Permanent).expect("remove");
        assert!(!target.exists());
    }

    #[test]
    fn rooted_layout_is_stable() {
        let dirs = AppDirs::rooted_at("/tmp/floret-test");
        assert!(dirs.config_file().ends_with("config/config.json"));
        assert!(dirs.notes_dir().ends_with("data/notes"));
    }
}
