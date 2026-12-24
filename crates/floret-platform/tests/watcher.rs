//! Real-filesystem integration tests for [`floret_platform::watcher`].
//!
//! Every test runs against its own temporary directory so tests execute in
//! parallel without interfering with each other or with a real Floret library.

use std::fs;
use std::io::Write as _;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use floret_platform::PlatformError;
use floret_platform::watcher::{DataDirWatcher, WatchEvent};

const EVENT_TIMEOUT: Duration = Duration::from_secs(5);
const POLL_INTERVAL: Duration = Duration::from_millis(15);

fn wait_for_event(watcher: &DataDirWatcher, timeout: Duration) -> Option<WatchEvent> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Some(event) = watcher.try_recv() {
            return Some(event);
        }
        thread::sleep(POLL_INTERVAL);
    }
    watcher.try_recv()
}

fn wait_until_drained(watcher: &DataDirWatcher, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if watcher.drain() {
            return true;
        }
        thread::sleep(POLL_INTERVAL);
    }
    watcher.drain()
}

#[test]
fn writing_modifying_and_removing_note_triggers_data_changed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let notes_dir = dir.path().join("notes");
    fs::create_dir_all(&notes_dir).expect("create notes dir");

    let watcher = DataDirWatcher::new(dir.path(), Duration::from_millis(50)).expect("start watch");
    assert_eq!(watcher.watched_dir(), dir.path());

    let note = notes_dir.join("abc.md");
    fs::write(&note, "# Hello\n").expect("create note");
    assert_eq!(
        wait_for_event(&watcher, EVENT_TIMEOUT),
        Some(WatchEvent::DataChanged),
        "creating notes/abc.md should trigger DataChanged"
    );

    // Let any trailing OS events settle before testing modification.
    thread::sleep(Duration::from_millis(100));
    let _ = watcher.drain();

    fs::write(&note, "# Hello, updated\n").expect("modify note");
    assert_eq!(
        wait_for_event(&watcher, EVENT_TIMEOUT),
        Some(WatchEvent::DataChanged),
        "modifying notes/abc.md should trigger DataChanged"
    );

    thread::sleep(Duration::from_millis(100));
    let _ = watcher.drain();

    fs::remove_file(&note).expect("remove note");
    assert_eq!(
        wait_for_event(&watcher, EVENT_TIMEOUT),
        Some(WatchEvent::DataChanged),
        "removing notes/abc.md should trigger DataChanged"
    );
}

#[test]
fn meta_and_categories_writes_trigger_data_changed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let meta_dir = dir.path().join("meta");
    fs::create_dir_all(&meta_dir).expect("create meta dir");

    let watcher = DataDirWatcher::new(dir.path(), Duration::from_millis(50)).expect("start watch");

    fs::write(meta_dir.join("abc.json"), r#"{"pinned":true}"#).expect("write meta");
    assert!(
        wait_until_drained(&watcher, EVENT_TIMEOUT),
        "writing meta/abc.json should trigger DataChanged"
    );
    assert!(!watcher.drain(), "drain should clear pending state");

    thread::sleep(Duration::from_millis(100));
    let _ = watcher.drain();

    fs::write(dir.path().join("categories.json"), r#"["Work"]"#).expect("write categories");
    assert!(
        wait_until_drained(&watcher, EVENT_TIMEOUT),
        "writing categories.json should trigger DataChanged"
    );
    assert!(!watcher.drain());
}

#[test]
fn atomic_temp_file_rename_into_note_triggers_data_changed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let notes_dir = dir.path().join("notes");
    fs::create_dir_all(&notes_dir).expect("create notes dir");

    let watcher = DataDirWatcher::new(dir.path(), Duration::from_millis(50)).expect("start watch");

    let target = notes_dir.join("abc.md");

    // First atomic write: plain temp file + rename.
    let tmp_path = notes_dir.join(".floret-atomic.tmp");
    fs::write(&tmp_path, "first atomic body").expect("write temp file");
    fs::rename(&tmp_path, &target).expect("rename temp into note");
    assert_eq!(
        wait_for_event(&watcher, EVENT_TIMEOUT),
        Some(WatchEvent::DataChanged),
        "atomic rename into notes/abc.md should trigger DataChanged"
    );

    thread::sleep(Duration::from_millis(100));
    let _ = watcher.drain();

    // Second atomic write: tempfile::Builder + persist (same mechanism as FsNoteStore).
    let mut tmp = tempfile::Builder::new()
        .prefix(".floret-")
        .suffix(".tmp")
        .tempfile_in(&notes_dir)
        .expect("create tempfile");
    tmp.write_all(b"replaced atomic body").expect("write temp");
    tmp.as_file().sync_all().expect("sync temp");
    tmp.persist(&target).expect("persist over existing note");

    assert_eq!(
        wait_for_event(&watcher, EVENT_TIMEOUT),
        Some(WatchEvent::DataChanged),
        "atomic persist replacing notes/abc.md should trigger DataChanged"
    );
}

#[test]
fn burst_of_rapid_writes_coalesces_into_one_or_two_events() {
    let dir = tempfile::tempdir().expect("tempdir");
    let notes_dir = dir.path().join("notes");
    fs::create_dir_all(&notes_dir).expect("create notes dir");

    let debounce = Duration::from_millis(200);
    let watcher = DataDirWatcher::new(dir.path(), debounce).expect("start watch");

    let target = notes_dir.join("burst.md");
    for i in 0..15 {
        fs::write(&target, format!("revision {i}\n")).expect("burst write");
    }

    let first = wait_for_event(&watcher, EVENT_TIMEOUT);
    assert_eq!(
        first,
        Some(WatchEvent::DataChanged),
        "burst must produce at least one DataChanged event"
    );

    let mut count = 1usize;
    let settle_until = Instant::now() + debounce * 2 + Duration::from_millis(100);
    while Instant::now() < settle_until {
        if watcher.try_recv().is_some() {
            count += 1;
        }
        thread::sleep(POLL_INTERVAL);
    }

    assert!(
        (1..=2).contains(&count),
        "expected 15 rapid writes to coalesce into 1..=2 events, got {count}"
    );
}

#[test]
fn ignored_files_produce_zero_events() {
    let dir = tempfile::tempdir().expect("tempdir");
    let notes_dir = dir.path().join("notes");
    let nested_notes_dir = notes_dir.join("nested");
    let meta_dir = dir.path().join("meta");
    let images_dir = dir.path().join("images");
    fs::create_dir_all(&nested_notes_dir).expect("create nested notes dir");
    fs::create_dir_all(&meta_dir).expect("create meta dir");
    fs::create_dir_all(&images_dir).expect("create images dir");

    let watcher = DataDirWatcher::new(dir.path(), Duration::from_millis(50)).expect("start watch");
    // macOS may still deliver the creation of `notes/` and `meta/` above,
    // which counts as a change.
    thread::sleep(Duration::from_millis(500));
    let _ = watcher.drain();

    fs::write(dir.path().join(".floret.lock"), b"lock").expect("write lock");
    fs::write(dir.path().join(".floret-moved"), b"moved").expect("write moved marker");
    fs::write(dir.path().join(".seeded"), b"seeded").expect("write seeded marker");
    fs::write(dir.path().join("categories.json.tmp"), b"[]").expect("write categories tmp");
    fs::write(notes_dir.join("abc.md.tmp"), b"draft").expect("write note tmp");
    fs::write(notes_dir.join(".floret-1234.tmp"), b"atomic").expect("write atomic tmp");
    fs::write(notes_dir.join(".hidden.md"), b"hidden").expect("write hidden md");
    fs::write(nested_notes_dir.join("deep.md"), b"deep").expect("write nested md");
    fs::write(meta_dir.join("abc.json.tmp"), b"{}").expect("write meta tmp");
    fs::write(meta_dir.join(".hidden.json"), b"{}").expect("write hidden json");
    fs::write(images_dir.join("pic.png"), b"\x89PNG").expect("write image");

    thread::sleep(Duration::from_millis(400));

    assert!(
        !watcher.drain(),
        "ignored files must not trigger DataChanged"
    );
    assert_eq!(watcher.try_recv(), None);
}

#[test]
fn unread_events_deduplicate_until_consumer_drains() {
    let dir = tempfile::tempdir().expect("tempdir");
    let notes_dir = dir.path().join("notes");
    fs::create_dir_all(&notes_dir).expect("create notes dir");

    let watcher = DataDirWatcher::new(dir.path(), Duration::from_millis(40)).expect("start watch");

    fs::write(notes_dir.join("one.md"), "one").expect("write one");
    thread::sleep(Duration::from_millis(300));
    fs::write(notes_dir.join("two.md"), "two").expect("write two");
    thread::sleep(Duration::from_millis(300));

    // Both debounced notifications arrived while unread and must collapse to one.
    assert_eq!(
        wait_for_event(&watcher, EVENT_TIMEOUT),
        Some(WatchEvent::DataChanged)
    );
    assert_eq!(
        watcher.try_recv(),
        None,
        "unread notifications must deduplicate to a single queued event"
    );
}

#[test]
fn tracks_subdirectories_created_after_watcher_starts() {
    let dir = tempfile::tempdir().expect("tempdir");
    let watcher = DataDirWatcher::new(dir.path(), Duration::from_millis(50)).expect("start watch");

    let notes_dir = dir.path().join("notes");
    fs::create_dir(&notes_dir).expect("create notes dir after watch start");
    // Give recursive backends (notably Linux inotify) a moment to register the
    // newly created subdirectory before writing into it.
    thread::sleep(Duration::from_millis(100));

    fs::write(notes_dir.join("late.md"), "created later").expect("write note");
    assert_eq!(
        wait_for_event(&watcher, EVENT_TIMEOUT),
        Some(WatchEvent::DataChanged)
    );
}

/// Waits out trailing events and a health check, then clears what is pending.
fn settle(watcher: &DataDirWatcher) {
    thread::sleep(Duration::from_millis(1500));
    let _ = watcher.drain();
}

#[test]
fn swapping_in_a_populated_notes_directory_triggers_data_changed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let notes_dir = dir.path().join("notes");
    let restored = dir.path().join("notes.restored");
    fs::create_dir_all(&notes_dir).expect("create notes dir");
    fs::create_dir_all(&restored).expect("create restored dir");
    fs::write(restored.join("restored.md"), "restored").expect("write restored note");

    let watcher = DataDirWatcher::new(dir.path(), Duration::from_millis(50)).expect("start watch");

    fs::rename(&notes_dir, dir.path().join("notes.old")).expect("move notes away");
    fs::rename(&restored, &notes_dir).expect("move restored notes in");
    assert_eq!(
        wait_for_event(&watcher, EVENT_TIMEOUT),
        Some(WatchEvent::DataChanged),
        "swapping the notes directory should trigger DataChanged"
    );

    settle(&watcher);
    fs::write(notes_dir.join("after.md"), "after").expect("write into swapped dir");
    assert_eq!(
        wait_for_event(&watcher, EVENT_TIMEOUT),
        Some(WatchEvent::DataChanged),
        "the swapped-in directory must be watched"
    );
}

/// Takes the data directory away. Renaming is preferred because it leaves the
/// watched directory alive; should the OS refuse to rename a directory that
/// has an open watch handle, delete it instead, which loses the watch too.
fn take_away(data: &Path, aside: &Path) {
    if fs::rename(data, aside).is_err() {
        fs::remove_dir_all(data).expect("remove data dir");
    }
}

#[test]
fn replacing_the_data_directory_re_establishes_the_watch() {
    let parent = tempfile::tempdir().expect("tempdir");
    let data = parent.path().join("data");
    let notes_dir = data.join("notes");
    fs::create_dir_all(&notes_dir).expect("create notes dir");

    let watcher = DataDirWatcher::new(&data, Duration::from_millis(50)).expect("start watch");

    take_away(&data, &parent.path().join("aside"));
    fs::create_dir_all(&notes_dir).expect("recreate data dir");
    fs::write(notes_dir.join("one.md"), "one").expect("write note");
    assert_eq!(
        wait_for_event(&watcher, EVENT_TIMEOUT),
        Some(WatchEvent::DataChanged),
        "a replaced data directory should trigger DataChanged"
    );

    settle(&watcher);
    fs::write(notes_dir.join("two.md"), "two").expect("write another note");
    assert_eq!(
        wait_for_event(&watcher, EVENT_TIMEOUT),
        Some(WatchEvent::DataChanged),
        "the new data directory must be watched"
    );
}

#[test]
fn a_data_directory_that_stays_away_is_picked_up_when_it_returns() {
    let parent = tempfile::tempdir().expect("tempdir");
    let data = parent.path().join("data");
    fs::create_dir(&data).expect("create data dir");

    let watcher = DataDirWatcher::new(&data, Duration::from_millis(50)).expect("start watch");

    take_away(&data, &parent.path().join("aside"));
    // Long enough for several failed attempts.
    thread::sleep(Duration::from_millis(2500));
    let _ = watcher.drain();

    fs::create_dir(&data).expect("recreate data dir");
    assert_eq!(
        wait_for_event(&watcher, Duration::from_secs(10)),
        Some(WatchEvent::DataChanged)
    );
}

#[test]
fn dropping_watcher_is_prompt_while_the_directory_is_missing() {
    let parent = tempfile::tempdir().expect("tempdir");
    let data = parent.path().join("data");
    fs::create_dir(&data).expect("create data dir");

    let watcher = DataDirWatcher::new(&data, Duration::from_millis(50)).expect("start watch");
    take_away(&data, &parent.path().join("aside"));
    thread::sleep(Duration::from_millis(2500));

    let started = Instant::now();
    drop(watcher);
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(500),
        "drop took {elapsed:?}"
    );
}

#[test]
fn dropping_watcher_returns_promptly_without_hanging() {
    let dir = tempfile::tempdir().expect("tempdir");
    let notes_dir = dir.path().join("notes");
    fs::create_dir_all(&notes_dir).expect("create notes dir");

    // Use a long debounce and trigger an event so the debounce worker is
    // actively waiting inside `recv_timeout(30s)` when `drop` runs.
    let watcher = DataDirWatcher::new(dir.path(), Duration::from_secs(30)).expect("start watch");
    fs::write(notes_dir.join("pending.md"), "pending").expect("trigger pending debounce");
    thread::sleep(Duration::from_millis(50));

    let started = Instant::now();
    drop(watcher);
    let elapsed = started.elapsed();

    assert!(
        elapsed < Duration::from_millis(500),
        "dropping DataDirWatcher should return promptly (< 500ms), took {elapsed:?}"
    );
}

#[test]
fn watch_rejects_missing_directory_and_regular_file() {
    let dir = tempfile::tempdir().expect("tempdir");

    let missing = dir.path().join("does-not-exist");
    assert!(DataDirWatcher::watch(&missing).is_err());

    let regular_file = dir.path().join("not-a-dir.txt");
    fs::write(&regular_file, "hello").expect("write regular file");
    assert!(matches!(
        DataDirWatcher::watch(&regular_file),
        Err(PlatformError::InvalidArgument { .. })
    ));
}
