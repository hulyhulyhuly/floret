//! Copying a data directory to a new location.

use std::fs::File;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use super::{
    CATEGORIES_FILE_NAME, HISTORY_DIR_NAME, IMAGES_DIR_NAME, META_DIR_NAME, MOVED_MARKER_FILE_NAME,
    NOTES_DIR_NAME, SEEDED_MARKER_FILE_NAME, is_temp_file_name, sync_dir,
};
use crate::error::{CoreError, Result};

const DATA_DIRS: [&str; 4] = [
    NOTES_DIR_NAME,
    META_DIR_NAME,
    IMAGES_DIR_NAME,
    HISTORY_DIR_NAME,
];
/// Top-level files that are part of the library. The lock file
/// ([`super::LOCK_FILE_NAME`]) is deliberately absent: it holds no data, a
/// store creates its own on first use, and a target folder that has one
/// (a store was opened there but never used) is still empty.
const DATA_FILES: [&str; 2] = [CATEGORIES_FILE_NAME, SEEDED_MARKER_FILE_NAME];

/// Copies Floret's data (`notes/`, `meta/`, `images/`, `history/`,
/// `categories.json` and the first-run marker) from `from` to `to`, verifying every copied file
/// byte for byte and flushing it to disk: the caller switches to `to` and
/// marks `from` as moved right after this returns, so by then the copy has
/// to survive a power loss.
///
/// Refuses to migrate into `from` itself or a directory inside it, and into
/// a directory that already holds Floret data, so nothing is ever
/// overwritten. On failure, everything copied so far is removed again. The
/// source is left untouched; deleting it is the caller's decision once the
/// app runs from `to`.
///
/// Nothing may write to `from` while this runs: flush pending saves first and
/// reopen the store at `to` afterwards.
pub fn migrate_data_dir(from: &Path, to: &Path) -> Result<()> {
    let source = from.canonicalize().map_err(|e| CoreError::io(from, e))?;
    if !source.is_dir() {
        return Err(CoreError::Migration(format!(
            "{} is not a directory",
            from.display()
        )));
    }
    let target = resolve_target(to)?;
    if target.starts_with(&source) {
        return Err(CoreError::Migration(format!(
            "cannot migrate {} into itself or one of its subdirectories ({})",
            from.display(),
            to.display()
        )));
    }
    if contains_floret_data(&target)? {
        return Err(CoreError::Migration(format!(
            "{} already contains Floret data",
            to.display()
        )));
    }

    let mut log = CopyLog::default();
    if let Err(error) = copy_data(&source, &target, &mut log) {
        log.rollback();
        return Err(error);
    }
    tracing::info!(
        from = %source.display(),
        to = %target.display(),
        files = log.files.len(),
        "migrated data directory"
    );
    Ok(())
}

/// Absolute, `..`-free form of `to` whose longest existing prefix is
/// canonicalized, so it compares correctly against the canonical source even
/// through symlinks or (on Windows) different letter case.
fn resolve_target(to: &Path) -> Result<PathBuf> {
    let absolute = std::path::absolute(to).map_err(|e| CoreError::io(to, e))?;
    let normalized = lexical_normalize(&absolute);

    let mut existing = normalized.as_path();
    let mut missing = Vec::new();
    loop {
        if let Ok(mut resolved) = existing.canonicalize() {
            resolved.extend(missing.iter().rev());
            return Ok(resolved);
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                missing.push(name.to_owned());
                existing = parent;
            }
            _ => return Ok(normalized),
        }
    }
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Whether `dir` holds anything Floret would write: a non-empty data
/// directory (or a file in its place) or one of the data files.
fn contains_floret_data(dir: &Path) -> Result<bool> {
    for name in DATA_DIRS {
        let path = dir.join(name);
        match std::fs::read_dir(&path) {
            Ok(mut entries) => {
                if entries.next().is_some() {
                    return Ok(true);
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            // Exists but is not a readable directory (e.g. a file): occupied.
            Err(_) if path.exists() => return Ok(true),
            Err(e) => return Err(CoreError::io(&path, e)),
        }
    }
    for name in DATA_FILES {
        let path = dir.join(name);
        if path.try_exists().map_err(|e| CoreError::io(&path, e))? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn copy_data(source: &Path, target: &Path, log: &mut CopyLog) -> Result<()> {
    log.create_dir_all(target)?;
    for name in DATA_DIRS {
        let from_dir = source.join(name);
        if !from_dir.is_dir() {
            continue;
        }
        let to_dir = target.join(name);
        log.create_dir_all(&to_dir)?;
        let entries = std::fs::read_dir(&from_dir).map_err(|e| CoreError::io(&from_dir, e))?;
        for entry in entries {
            let entry = entry.map_err(|e| CoreError::io(&from_dir, e))?;
            let path = entry.path();
            let file_name = entry.file_name();
            if file_name.to_str().is_some_and(is_temp_file_name) {
                continue;
            }
            if !path.is_file() {
                tracing::warn!(path = %path.display(), "not migrating unexpected non-file entry");
                continue;
            }
            log.copy_file(&path, &to_dir.join(&file_name))?;
        }
    }
    for name in DATA_FILES {
        let path = source.join(name);
        if path.is_file() {
            log.copy_file(&path, &target.join(name))?;
        }
    }
    // Migrating back into a folder that was previously moved away from must
    // clear its stale `.floret-moved` marker so the reopened store works.
    let stale_moved = target.join(MOVED_MARKER_FILE_NAME);
    match std::fs::remove_file(&stale_moved) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(CoreError::io(&stale_moved, e)),
    }
    log.sync_dirs(target);
    Ok(())
}

/// Files and directories created during a migration, for rollback.
#[derive(Debug, Default)]
struct CopyLog {
    files: Vec<PathBuf>,
    dirs: Vec<PathBuf>,
}

impl CopyLog {
    fn create_dir_all(&mut self, dir: &Path) -> Result<()> {
        let mut created = Vec::new();
        let mut current = Some(dir);
        while let Some(path) = current {
            if path.exists() {
                break;
            }
            created.push(path.to_owned());
            current = path.parent();
        }
        std::fs::create_dir_all(dir).map_err(|e| CoreError::io(dir, e))?;
        // Outermost first, so rollback can remove them innermost first.
        self.dirs.extend(created.into_iter().rev());
        Ok(())
    }

    /// Copies a file, keeps its modification time (synthesized metadata of
    /// notes without a sidecar is derived from it) and permissions, flushes
    /// it to disk and verifies the bytes.
    fn copy_file(&mut self, from: &Path, to: &Path) -> Result<()> {
        let mut source = File::open(from).map_err(|e| CoreError::io(from, e))?;
        // `create_new`: never overwrite anything, even a file that appeared
        // after the target was checked. Logged before the first byte, so a
        // copy cut short (disk full) is rolled back too.
        let mut copy = File::create_new(to).map_err(|e| CoreError::io(to, e))?;
        self.files.push(to.to_owned());
        std::io::copy(&mut source, &mut copy).map_err(|e| CoreError::io(to, e))?;

        if let Ok(metadata) = source.metadata() {
            if let Err(error) = metadata.modified().and_then(|time| copy.set_modified(time)) {
                tracing::debug!(path = %to.display(), %error, "could not preserve modification time");
            }
            if let Err(error) = copy.set_permissions(metadata.permissions()) {
                tracing::debug!(path = %to.display(), %error, "could not preserve permissions");
            }
        }
        copy.sync_all().map_err(|e| CoreError::io(to, e))?;
        drop(copy);

        let original = std::fs::read(from).map_err(|e| CoreError::io(from, e))?;
        let copy = std::fs::read(to).map_err(|e| CoreError::io(to, e))?;
        if original != copy {
            return Err(CoreError::Migration(format!(
                "verification failed for {}",
                to.display()
            )));
        }
        Ok(())
    }

    /// Makes the new directory entries durable (Unix; see [`sync_dir`]).
    fn sync_dirs(&self, target: &Path) {
        for name in DATA_DIRS {
            let dir = target.join(name);
            if dir.is_dir() {
                sync_dir(&dir);
            }
        }
        sync_dir(target);
        // The entry of each created directory lives in its parent.
        for parent in self.dirs.iter().filter_map(|dir| dir.parent()) {
            sync_dir(parent);
        }
    }

    fn rollback(&self) {
        for file in self.files.iter().rev() {
            if let Err(error) = remove_even_if_read_only(file) {
                tracing::warn!(path = %file.display(), %error, "rollback could not remove copied file");
            }
        }
        for dir in self.dirs.iter().rev() {
            // Only succeeds for directories that are empty again.
            let _ = std::fs::remove_dir(dir);
        }
    }
}

/// Removes a copied file. Copies keep the read-only attribute of their
/// source, and Windows refuses to delete a file that has it.
fn remove_even_if_read_only(path: &Path) -> std::io::Result<()> {
    std::fs::remove_file(path).or_else(|error| {
        if error.kind() != ErrorKind::PermissionDenied {
            return Err(error);
        }
        let mut permissions = std::fs::metadata(path)?.permissions();
        // Deleted right away, so who else may write it does not matter.
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        std::fs::set_permissions(path, permissions)?;
        std::fs::remove_file(path)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Note;
    use crate::storage::{FsNoteStore, LOCK_FILE_NAME, NoteStore};

    fn populated_source(root: &Path) -> (PathBuf, FsNoteStore, Note) {
        let source = root.join("source");
        let store = FsNoteStore::open(&source).expect("open");
        let mut note = Note::new("# Migrate me\n\n![x](images/pic.png)");
        note.category = "Work".into();
        store.save(&note).expect("save");
        store.create_category("Empty").expect("category");
        std::fs::write(store.images_dir().join("pic.png"), b"png bytes").expect("image");
        std::fs::write(store.notes_dir().join(".floret-x.tmp"), "partial").expect("tmp");
        store
            .seed_welcome_note_if_empty(crate::i18n::Locale::English)
            .expect("seed marker");
        (source, store, note)
    }

    #[test]
    fn migrates_everything_and_verifies() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (source, old_store, note) = populated_source(dir.path());
        let target = dir.path().join("elsewhere").join("floret");

        migrate_data_dir(&source, &target).expect("migrate");
        assert!(source.join(LOCK_FILE_NAME).is_file(), "the source was used");
        assert!(
            !target.join(LOCK_FILE_NAME).exists(),
            "the lock file is not data and is not copied"
        );

        let new_store = FsNoteStore::open(&target).expect("open target");
        assert_eq!(
            new_store.list().expect("list"),
            old_store.list().expect("list")
        );
        assert_eq!(new_store.load(note.id).expect("load"), note);
        assert_eq!(
            new_store.list_categories().expect("categories"),
            old_store.list_categories().expect("categories")
        );
        assert_eq!(
            std::fs::read(new_store.images_dir().join("pic.png")).expect("image"),
            b"png bytes"
        );
        assert!(target.join(SEEDED_MARKER_FILE_NAME).exists());
        assert!(
            !new_store.notes_dir().join(".floret-x.tmp").exists(),
            "temp files skipped"
        );
        assert!(old_store.note_path(note.id).exists(), "source untouched");
    }

    #[test]
    fn migrates_into_existing_empty_directory() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (source, _store, note) = populated_source(dir.path());
        let target = dir.path().join("empty");
        std::fs::create_dir(&target).expect("mkdir");
        std::fs::write(target.join("unrelated.txt"), "hi").expect("unrelated");

        migrate_data_dir(&source, &target).expect("migrate");
        assert!(
            FsNoteStore::open(&target)
                .expect("open")
                .load(note.id)
                .is_ok()
        );
        assert!(target.join("unrelated.txt").exists());
    }

    #[test]
    fn refuses_self_and_descendants() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (source, _store, _note) = populated_source(dir.path());
        for target in [
            source.clone(),
            source.join("nested"),
            source.join("notes").join("deeper"),
            source.join("..").join("source").join("sub"),
            source.join("."),
        ] {
            assert!(
                matches!(
                    migrate_data_dir(&source, &target),
                    Err(CoreError::Migration(_))
                ),
                "{}",
                target.display()
            );
        }
        assert!(
            !source.join("nested").exists(),
            "nothing created on refusal"
        );
    }

    #[test]
    fn refuses_target_with_existing_data() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (source, _store, _note) = populated_source(dir.path());

        let with_notes = dir.path().join("with-notes");
        FsNoteStore::open(&with_notes)
            .expect("open")
            .save(&Note::new("existing"))
            .expect("save");
        assert!(matches!(
            migrate_data_dir(&source, &with_notes),
            Err(CoreError::Migration(_))
        ));

        let with_categories = dir.path().join("with-categories");
        std::fs::create_dir(&with_categories).expect("mkdir");
        std::fs::write(with_categories.join(CATEGORIES_FILE_NAME), "[]").expect("write");
        assert!(matches!(
            migrate_data_dir(&source, &with_categories),
            Err(CoreError::Migration(_))
        ));

        let file_in_place = dir.path().join("file-in-place");
        std::fs::create_dir(&file_in_place).expect("mkdir");
        std::fs::write(file_in_place.join(NOTES_DIR_NAME), "not a dir").expect("write");
        assert!(matches!(
            migrate_data_dir(&source, &file_in_place),
            Err(CoreError::Migration(_))
        ));

        // Empty data directories and the lock file (a store that was opened
        // and read, but never written) are fine.
        let fresh = dir.path().join("fresh");
        let fresh_store = FsNoteStore::open(&fresh).expect("open");
        assert!(fresh_store.list().expect("list").is_empty());
        assert!(fresh.join(LOCK_FILE_NAME).is_file());
        migrate_data_dir(&source, &fresh).expect("migrate into fresh store");
    }

    #[test]
    fn missing_source_is_an_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let result = migrate_data_dir(&dir.path().join("absent"), &dir.path().join("to"));
        assert!(result.expect_err("missing source").is_not_found());

        let file = dir.path().join("file");
        std::fs::write(&file, "x").expect("write");
        assert!(matches!(
            migrate_data_dir(&file, &dir.path().join("to")),
            Err(CoreError::Migration(_))
        ));
    }

    #[test]
    fn rollback_removes_only_what_was_created() {
        let dir = tempfile::tempdir().expect("tempdir");
        let src = dir.path().join("a.txt");
        std::fs::write(&src, "a").expect("write");
        let existing = dir.path().join("existing");
        std::fs::create_dir(&existing).expect("mkdir");
        std::fs::write(existing.join("keep.txt"), "keep").expect("write");

        let mut log = CopyLog::default();
        let new_dir = dir.path().join("new").join("deep");
        log.create_dir_all(&new_dir).expect("mkdir");
        log.copy_file(&src, &new_dir.join("a.txt")).expect("copy");
        log.copy_file(&src, &existing.join("a.txt")).expect("copy");
        log.rollback();

        assert!(!dir.path().join("new").exists());
        assert!(existing.join("keep.txt").exists());
        assert!(!existing.join("a.txt").exists());
        assert!(src.exists());
    }

    #[test]
    fn read_only_files_are_copied_and_rolled_back() {
        let dir = tempfile::tempdir().expect("tempdir");
        let src = dir.path().join("a.md");
        std::fs::write(&src, "locked").expect("write");
        let mut permissions = std::fs::metadata(&src).expect("metadata").permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&src, permissions).expect("read-only");

        let target = dir.path().join("target");
        let mut log = CopyLog::default();
        log.create_dir_all(&target).expect("mkdir");
        let copy = target.join("a.md");
        log.copy_file(&src, &copy).expect("copy");
        assert_eq!(std::fs::read(&copy).expect("read"), b"locked");
        assert!(
            std::fs::metadata(&copy)
                .expect("metadata")
                .permissions()
                .readonly()
        );

        log.rollback();
        assert!(!target.exists(), "nothing is left to block a retry");
        // Lets the temp folder be cleaned up on Windows.
        remove_even_if_read_only(&src).expect("clean up");
    }

    #[test]
    fn a_failed_copy_leaves_nothing_behind_and_never_overwrites() {
        let dir = tempfile::tempdir().expect("tempdir");
        let existing = dir.path().join("existing.md");
        std::fs::write(&existing, "keep").expect("write");
        let src = dir.path().join("a.md");
        std::fs::write(&src, "new").expect("write");

        let mut log = CopyLog::default();
        assert!(log.copy_file(&src, &existing).is_err());
        let absent = dir.path().join("absent");
        assert!(log.copy_file(&absent, &dir.path().join("b.md")).is_err());
        log.rollback();
        assert_eq!(std::fs::read(&existing).expect("read"), b"keep");
        assert!(!dir.path().join("b.md").exists());
    }

    #[test]
    fn lexical_normalize_resolves_dots() {
        let base = std::env::temp_dir();
        assert_eq!(
            lexical_normalize(&base.join("a").join("..").join("b").join(".")),
            base.join("b")
        );
    }

    #[test]
    fn migrating_into_a_formerly_moved_folder_clears_the_marker() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (source, _store, note) = populated_source(dir.path());
        let target = dir.path().join("former");
        std::fs::create_dir_all(&target).expect("mkdir");
        std::fs::write(target.join(MOVED_MARKER_FILE_NAME), "/somewhere/else").expect("marker");

        migrate_data_dir(&source, &target).expect("migrate");
        assert!(!target.join(MOVED_MARKER_FILE_NAME).exists());
        let reopened = FsNoteStore::open(&target).expect("open");
        assert_eq!(reopened.load(note.id).expect("load"), note);
    }
}
