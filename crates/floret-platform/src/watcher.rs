//! Pure-Rust filesystem watcher for Floret's data directory.
//!
//! Monitors a data directory recursively via [`notify::RecommendedWatcher`],
//! filters events down to tracked note/metadata/category files, and debounces
//! bursts into coalesced [`WatchEvent::DataChanged`] notifications that the
//! app's platform event pump can poll without blocking.
//!
//! Tracked paths (relative to the watched data directory):
//! - `notes/<name>.md` (non-hidden, direct children of `notes/`)
//! - `meta/<name>.json` (non-hidden, direct children of `meta/`)
//! - `categories.json` at the root
//!
//! Lock files (`.floret.lock`), migration markers (`.floret-moved`), first-run
//! markers (`.seeded`), atomic-write temp files (`*.tmp`, `.floret-*`),
//! images (`images/*`), hidden dot-files, and nested subdirectories are ignored.

use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError, TrySendError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use notify::event::{EventKind, MetadataKind, ModifyKind};
use notify::{Config, EventKindMask, RecommendedWatcher, RecursiveMode, Watcher as _};

use crate::{PlatformError, Result};

/// Default quiet period after the last relevant filesystem event before
/// emitting [`WatchEvent::DataChanged`].
pub const DEFAULT_DEBOUNCE: Duration = Duration::from_millis(250);

/// A coalesced filesystem notification for the watched data directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchEvent {
    /// One or more tracked files (`notes/*.md`, `meta/*.json`, or
    /// `categories.json`) were created, modified, renamed, or removed.
    DataChanged,
}

/// Configuration for [`DataDirWatcher`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WatchConfig {
    /// Quiet period after the last relevant filesystem event before emitting
    /// [`WatchEvent::DataChanged`].
    pub debounce: Duration,
}

impl Default for WatchConfig {
    fn default() -> Self {
        Self {
            debounce: DEFAULT_DEBOUNCE,
        }
    }
}

/// Internal signal sent to the debounce worker thread.
enum Signal {
    Activity,
    Stop,
}

/// Watches a Floret data directory and emits debounced [`WatchEvent`]s.
///
/// Dropping the watcher signals the debounce thread to stop, tears down the
/// underlying OS watcher, and joins the worker thread before returning.
pub struct DataDirWatcher {
    watched_dir: PathBuf,
    debounce: Duration,
    events: mpsc::Receiver<WatchEvent>,
    stop_tx: Option<mpsc::Sender<Signal>>,
    watcher: Option<RecommendedWatcher>,
    worker: Option<JoinHandle<()>>,
}

impl fmt::Debug for DataDirWatcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DataDirWatcher")
            .field("watched_dir", &self.watched_dir)
            .field("debounce", &self.debounce)
            .finish_non_exhaustive()
    }
}

impl DataDirWatcher {
    /// Starts watching `dir` with the default [`WatchConfig`] (250ms debounce).
    pub fn watch(dir: &Path) -> Result<Self> {
        Self::with_config(dir, WatchConfig::default())
    }

    /// Starts watching `dir` recursively with the given trailing-edge
    /// `debounce` duration.
    pub fn new(dir: &Path, debounce: Duration) -> Result<Self> {
        Self::with_config(dir, WatchConfig { debounce })
    }

    /// Starts watching `dir` recursively using `config`.
    pub fn with_config(dir: &Path, config: WatchConfig) -> Result<Self> {
        let metadata = std::fs::metadata(dir)?;
        if !metadata.is_dir() {
            return Err(PlatformError::InvalidArgument {
                what: "data directory",
                value: dir.display().to_string(),
                reason: "path is not a directory",
            });
        }

        let watched_dir = dir.to_path_buf();
        let canonical_root = std::fs::canonicalize(dir).unwrap_or_else(|_| watched_dir.clone());
        let raw_root = watched_dir.clone();

        let (signal_tx, signal_rx) = mpsc::channel::<Signal>();
        // Capacity 1 deduplicates unread `DataChanged` notifications so an
        // unpolled consumer never accumulates an unbounded backlog.
        let (out_tx, out_rx) = mpsc::sync_channel::<WatchEvent>(1);

        let cb_tx = signal_tx.clone();
        let cb_canonical = canonical_root.clone();
        let cb_raw = raw_root;
        // Request only create/remove/modify events so Linux inotify does not
        // wake up on read-only opens/closes when Floret itself reloads notes.
        let notify_config = Config::default().with_event_kinds(EventKindMask::CORE);
        let mut watcher = RecommendedWatcher::new(
            move |result: notify::Result<notify::Event>| match result {
                Ok(event) => {
                    if is_relevant_event(&cb_canonical, &cb_raw, &event) {
                        tracing::trace!(
                            kind = ?event.kind,
                            paths = ?event.paths,
                            rescan = event.need_rescan(),
                            "relevant data directory event"
                        );
                        let _ = cb_tx.send(Signal::Activity);
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "filesystem watcher reported an error");
                }
            },
            notify_config,
        )?;

        watch_recursive_with_retry(&mut watcher, &canonical_root)?;

        let debounce = config.debounce;
        let worker = thread::Builder::new()
            .name("floret-watcher".to_owned())
            .spawn(move || debounce_loop(&signal_rx, &out_tx, debounce))?;

        tracing::debug!(
            dir = %watched_dir.display(),
            ?debounce,
            "started data directory watcher"
        );

        Ok(Self {
            watched_dir,
            debounce,
            events: out_rx,
            stop_tx: Some(signal_tx),
            watcher: Some(watcher),
            worker: Some(worker),
        })
    }

    /// Directory path passed when constructing this watcher.
    pub fn watched_dir(&self) -> &Path {
        &self.watched_dir
    }

    /// Returns the next pending debounced event without blocking.
    pub fn try_recv(&self) -> Option<WatchEvent> {
        self.events.try_recv().ok()
    }

    /// Drains all pending events and returns `true` if at least one
    /// [`WatchEvent::DataChanged`] arrived since the last poll.
    pub fn drain(&self) -> bool {
        let mut changed = false;
        while let Ok(event) = self.events.try_recv() {
            match event {
                WatchEvent::DataChanged => changed = true,
            }
        }
        changed
    }
}

impl Drop for DataDirWatcher {
    fn drop(&mut self) {
        // Wake the debounce thread first so shutdown does not wait for a
        // pending debounce timer to expire.
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(Signal::Stop);
        }
        // Tear down the OS watcher and release the callback's sender clone.
        drop(self.watcher.take());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// Installs a recursive watch, retrying macOS FSEvents' transient
/// `WatchStartFailed` error with short exponential backoff.
fn watch_recursive_with_retry(watcher: &mut RecommendedWatcher, path: &Path) -> Result<()> {
    const MAX_RETRIES: usize = 5;
    const BASE_DELAY: Duration = Duration::from_millis(25);

    for attempt in 0..=MAX_RETRIES {
        match watcher.watch(path, RecursiveMode::Recursive) {
            Ok(()) => return Ok(()),
            Err(err)
                if matches!(err.kind, notify::ErrorKind::WatchStartFailed)
                    && attempt < MAX_RETRIES =>
            {
                tracing::debug!(
                    path = %path.display(),
                    attempt,
                    "filesystem watch start failed transiently; retrying"
                );
                let _ = watcher.unwatch(path);
                thread::sleep(BASE_DELAY * (1u32 << attempt));
            }
            Err(err) => return Err(err.into()),
        }
    }
    unreachable!("retry loop always returns on final attempt")
}

/// Trailing-edge debounce worker loop.
fn debounce_loop(
    signal_rx: &mpsc::Receiver<Signal>,
    out_tx: &mpsc::SyncSender<WatchEvent>,
    debounce: Duration,
) {
    let mut deadline: Option<Instant> = None;

    loop {
        match deadline {
            None => match signal_rx.recv() {
                Ok(Signal::Activity) => {
                    if debounce.is_zero() {
                        if !emit_change(out_tx) {
                            break;
                        }
                    } else {
                        deadline = Some(Instant::now() + debounce);
                    }
                }
                Ok(Signal::Stop) | Err(_) => break,
            },
            Some(target) => {
                let remaining = target.saturating_duration_since(Instant::now());
                match signal_rx.recv_timeout(remaining) {
                    Ok(Signal::Activity) => {
                        deadline = Some(Instant::now() + debounce);
                    }
                    Ok(Signal::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                    Err(RecvTimeoutError::Timeout) => {
                        deadline = None;
                        if !emit_change(out_tx) {
                            break;
                        }
                    }
                }
            }
        }
    }
}

/// Emits a coalesced [`WatchEvent::DataChanged`], returning `false` if the
/// receiver has been dropped.
fn emit_change(out_tx: &mpsc::SyncSender<WatchEvent>) -> bool {
    match out_tx.try_send(WatchEvent::DataChanged) {
        Ok(()) | Err(TrySendError::Full(_)) => true,
        Err(TrySendError::Disconnected(_)) => false,
    }
}

fn is_relevant_event(canonical_root: &Path, raw_root: &Path, event: &notify::Event) -> bool {
    // Kernel/backend overflow notices may carry no paths; always trigger a
    // reload so bulk external changes are never silently missed.
    if event.need_rescan() {
        return true;
    }
    if !is_relevant_event_kind(event.kind) {
        return false;
    }
    event
        .paths
        .iter()
        .any(|path| is_relevant_path(canonical_root, path) || is_relevant_path(raw_root, path))
}

fn is_relevant_event_kind(kind: EventKind) -> bool {
    match kind {
        EventKind::Create(_) | EventKind::Remove(_) | EventKind::Any => true,
        EventKind::Modify(ModifyKind::Metadata(MetadataKind::AccessTime)) => false,
        EventKind::Modify(_) => true,
        EventKind::Access(_) | EventKind::Other => false,
    }
}

/// Returns whether `path` refers to a tracked Floret data file under `root`:
/// - `notes/<name>.md` (non-hidden, no nested subdirectories)
/// - `meta/<name>.json` (non-hidden, no nested subdirectories)
/// - `categories.json` at `root`
///
/// Everything else (`.floret.lock`, `.floret-moved`, `.seeded`, `*.tmp`,
/// `images/*`, hidden dot-files, subdirectories, and unrelated paths) returns
/// `false`.
pub(crate) fn is_relevant_path(root: &Path, path: &Path) -> bool {
    // Fast path: native OS component-wise prefix match (preserves support for
    // non-UTF-8 ancestor directory names with zero heap allocation).
    if let Ok(relative) = path.strip_prefix(root) {
        return is_relevant_relative_path(relative);
    }

    // Fallback: handle cross-platform canonicalization and prefix quirks
    // (`\\?\` / `\\?\UNC\` verbatim prefixes, drive-letter casing, mixed path
    // separators, and macOS `/private/{var,tmp,etc}` symlink prefixes).
    let (Some(root_str), Some(path_str)) = (root.to_str(), path.to_str()) else {
        return false;
    };
    let root_norm = NormalizedPath::parse(root_str);
    let path_norm = NormalizedPath::parse(path_str);
    let Some(relative_segments) = path_norm.strip_prefix(&root_norm) else {
        return false;
    };
    if relative_segments.contains(&"..") {
        return false;
    }
    is_relevant_relative_segments(relative_segments)
}

fn is_relevant_relative_path(relative: &Path) -> bool {
    let mut segments = [""; 2];
    let mut len = 0;

    for component in relative.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => {
                if len >= segments.len() {
                    return false;
                }
                let Some(part) = part.to_str() else {
                    return false;
                };
                segments[len] = part;
                len += 1;
            }
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return false,
        }
    }

    is_relevant_relative_segments(&segments[..len])
}

fn is_relevant_relative_segments(segments: &[&str]) -> bool {
    match segments {
        ["categories.json"] => true,
        ["notes", name] => is_tracked_file(name, ".md"),
        ["meta", name] => is_tracked_file(name, ".json"),
        _ => false,
    }
}

fn is_tracked_file(name: &str, expected_suffix: &str) -> bool {
    if name.starts_with('.') {
        return false;
    }
    name.strip_suffix(expected_suffix)
        .is_some_and(|stem| !stem.is_empty())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RootKind {
    UnixAbs,
    WindowsDrive(u8),
    WindowsUnc,
    Relative,
}

struct NormalizedPath<'a> {
    kind: RootKind,
    segments: Vec<&'a str>,
}

impl<'a> NormalizedPath<'a> {
    fn parse(raw: &'a str) -> Self {
        let (kind, rest) = if let Some(rest) = raw
            .strip_prefix(r"\\?\UNC\")
            .or_else(|| raw.strip_prefix(r"\\?\unc\"))
        {
            (RootKind::WindowsUnc, rest)
        } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
            parse_drive_or_relative(rest)
        } else if let Some(rest) = raw.strip_prefix(r"\\") {
            (RootKind::WindowsUnc, rest)
        } else if let Some(rest) = raw.strip_prefix('/') {
            (RootKind::UnixAbs, rest)
        } else {
            parse_drive_or_relative(raw)
        };

        let segments = rest
            .split(['/', '\\'])
            .filter(|seg| !seg.is_empty() && *seg != ".")
            .collect();

        Self { kind, segments }
    }

    fn strip_prefix(&self, root: &Self) -> Option<&[&'a str]> {
        if self.kind != root.kind {
            return None;
        }
        let case_insensitive =
            matches!(self.kind, RootKind::WindowsDrive(_) | RootKind::WindowsUnc);

        if let Some(tail) = strip_segments(&self.segments, &root.segments, case_insensitive) {
            return Some(tail);
        }

        // macOS symlinks `/var`, `/tmp`, and `/etc` to `/private/{var,tmp,etc}`.
        // FSEvents may report the canonical spelling while callers pass the
        // symlinked path (or vice versa).
        if self.kind == RootKind::UnixAbs {
            let self_unprefixed = strip_macos_private(&self.segments);
            let root_unprefixed = strip_macos_private(&root.segments);
            return strip_segments(self_unprefixed, root_unprefixed, false);
        }

        None
    }
}

fn parse_drive_or_relative(raw: &str) -> (RootKind, &str) {
    let bytes = raw.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let rest = &raw[2..];
        if rest.is_empty() || rest.starts_with('\\') || rest.starts_with('/') {
            return (RootKind::WindowsDrive(bytes[0].to_ascii_uppercase()), rest);
        }
    }
    (RootKind::Relative, raw)
}

fn strip_macos_private<'a, 'b>(segments: &'b [&'a str]) -> &'b [&'a str] {
    match segments {
        ["private", "var" | "tmp" | "etc", ..] => &segments[1..],
        _ => segments,
    }
}

fn strip_segments<'a, 'b>(
    path: &'b [&'a str],
    prefix: &[&str],
    case_insensitive: bool,
) -> Option<&'b [&'a str]> {
    if path.len() < prefix.len() {
        return None;
    }
    let matches = path.iter().zip(prefix.iter()).all(|(a, b)| {
        if case_insensitive {
            a.eq_ignore_ascii_case(b)
        } else {
            a == b
        }
    });
    matches.then(|| &path[prefix.len()..])
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::{
        AccessKind, AccessMode, CreateKind, DataChange, Flag, RemoveKind, RenameMode,
    };

    #[test]
    fn default_watch_config_uses_250ms_debounce() {
        assert_eq!(WatchConfig::default().debounce, Duration::from_millis(250));
        assert_eq!(DEFAULT_DEBOUNCE, Duration::from_millis(250));
    }

    #[test]
    fn relevant_paths_match_unix_layout() {
        let root = Path::new("/home/alice/.local/share/floret");

        assert!(is_relevant_path(
            root,
            Path::new("/home/alice/.local/share/floret/notes/0196a1b2.md")
        ));
        assert!(is_relevant_path(
            root,
            Path::new("/home/alice/.local/share/floret/notes/welcome-note.md")
        ));
        assert!(is_relevant_path(
            root,
            Path::new("/home/alice/.local/share/floret/meta/0196a1b2.json")
        ));
        assert!(is_relevant_path(
            root,
            Path::new("/home/alice/.local/share/floret/categories.json")
        ));
        // Trailing slash on root and Unicode note names.
        assert!(is_relevant_path(
            Path::new("/home/alice/.local/share/floret/"),
            Path::new("/home/alice/.local/share/floret/notes/筆記-note.md")
        ));
    }

    #[test]
    fn relevant_paths_match_windows_layout_and_verbatim_prefixes() {
        let verbatim_root = Path::new(r"\\?\C:\Users\Alice\AppData\Roaming\floret");
        let plain_root = Path::new(r"C:\Users\Alice\AppData\Roaming\floret");
        let lower_drive_root = Path::new(r"c:\users\alice\appdata\roaming\floret");

        let candidates = [
            r"C:\Users\Alice\AppData\Roaming\floret\notes\abc.md",
            r"\\?\C:\Users\Alice\AppData\Roaming\floret\notes\abc.md",
            r"c:/Users/Alice/AppData/Roaming/floret/meta/abc.json",
            r"C:\Users\Alice\AppData\Roaming\floret\categories.json",
        ];

        for root in [verbatim_root, plain_root, lower_drive_root] {
            for candidate in candidates {
                assert!(
                    is_relevant_path(root, Path::new(candidate)),
                    "expected relevant: root={root:?}, path={candidate:?}"
                );
            }
        }

        // UNC verbatim vs standard UNC prefix
        let unc_verbatim = Path::new(r"\\?\UNC\server\share\floret");
        let unc_plain = Path::new(r"\\server\share\floret");
        assert!(is_relevant_path(
            unc_verbatim,
            Path::new(r"\\server\share\floret\notes\abc.md")
        ));
        assert!(is_relevant_path(
            unc_plain,
            Path::new(r"\\?\UNC\server\share\floret\meta\abc.json")
        ));
    }

    #[test]
    fn relevant_paths_handle_macos_private_symlink_prefix() {
        let symlink_root = Path::new("/var/folders/ab/cd/T/.tmp123");
        let canonical_root = Path::new("/private/var/folders/ab/cd/T/.tmp123");

        assert!(is_relevant_path(
            symlink_root,
            Path::new("/private/var/folders/ab/cd/T/.tmp123/notes/abc.md")
        ));
        assert!(is_relevant_path(
            canonical_root,
            Path::new("/var/folders/ab/cd/T/.tmp123/meta/abc.json")
        ));
        assert!(is_relevant_path(
            Path::new("/tmp/floret"),
            Path::new("/private/tmp/floret/categories.json")
        ));
    }

    #[test]
    fn ignores_lock_markers_temp_images_hidden_nested_and_unrelated_paths() {
        let unix_root = Path::new("/data/floret");
        let unix_ignored = [
            "/data/floret",
            "/data/floret/notes",
            "/data/floret/meta",
            "/data/floret/images",
            "/data/floret/.floret.lock",
            "/data/floret/.floret-moved",
            "/data/floret/.seeded",
            "/data/floret/.DS_Store",
            "/data/floret/config.json",
            "/data/floret/categories.json.tmp",
            "/data/floret/.floret-tmp123.tmp",
            "/data/floret/notes/abc.md.tmp",
            "/data/floret/notes/.floret-abc123.tmp",
            "/data/floret/notes/.hidden.md",
            "/data/floret/notes/.md",
            "/data/floret/notes/abc.txt",
            "/data/floret/notes/abc.json",
            "/data/floret/notes/sub/abc.md",
            "/data/floret/notes/a/b/abc.md",
            "/data/floret/meta/abc.json.tmp",
            "/data/floret/meta/.floret-abc123.tmp",
            "/data/floret/meta/.hidden.json",
            "/data/floret/meta/.json",
            "/data/floret/meta/abc.md",
            "/data/floret/meta/sub/abc.json",
            "/data/floret/images/a.png",
            "/data/floret/images/not-a-note.md",
            "/data/floret/notes/../categories.json",
            "/data/floret/notes/../.floret.lock",
            "/data/floret-backup/notes/abc.md",
            "/other/floret/notes/abc.md",
            "notes/abc.md",
        ];

        for path in unix_ignored {
            assert!(
                !is_relevant_path(unix_root, Path::new(path)),
                "expected ignored: {path}"
            );
        }

        let win_root = Path::new(r"C:\Users\Alice\floret");
        let win_ignored = [
            r"C:\Users\Alice\floret\.floret.lock",
            r"C:\Users\Alice\floret\.floret-moved",
            r"C:\Users\Alice\floret\.seeded",
            r"C:\Users\Alice\floret\notes\abc.md.tmp",
            r"C:\Users\Alice\floret\notes\.floret-123.tmp",
            r"C:\Users\Alice\floret\notes\nested\abc.md",
            r"C:\Users\Alice\floret\meta\.hidden.json",
            r"C:\Users\Alice\floret\images\pic.png",
            r"D:\Users\Alice\floret\notes\abc.md",
            r"C:\Users\Alice\floret2\notes\abc.md",
            r"C:\Users\Alice\floret\notes\..\categories.json",
        ];

        for path in win_ignored {
            assert!(
                !is_relevant_path(win_root, Path::new(path)),
                "expected ignored: {path}"
            );
        }
    }

    #[test]
    fn event_filter_accepts_mutations_and_rescan_but_rejects_access_events() {
        let root = Path::new("/data/floret");
        let note_path = PathBuf::from("/data/floret/notes/abc.md");

        let accepted_kinds = [
            EventKind::Create(CreateKind::File),
            EventKind::Modify(ModifyKind::Data(DataChange::Content)),
            EventKind::Modify(ModifyKind::Name(RenameMode::To)),
            EventKind::Modify(ModifyKind::Metadata(MetadataKind::WriteTime)),
            EventKind::Remove(RemoveKind::File),
            EventKind::Any,
        ];
        for kind in accepted_kinds {
            let event = notify::Event::new(kind).add_path(note_path.clone());
            assert!(is_relevant_event(root, root, &event), "expected {kind:?}");
        }

        let ignored_kinds = [
            EventKind::Access(AccessKind::Read),
            EventKind::Access(AccessKind::Open(AccessMode::Read)),
            EventKind::Access(AccessKind::Close(AccessMode::Read)),
            EventKind::Modify(ModifyKind::Metadata(MetadataKind::AccessTime)),
            EventKind::Other,
        ];
        for kind in ignored_kinds {
            let event = notify::Event::new(kind).add_path(note_path.clone());
            assert!(!is_relevant_event(root, root, &event), "ignored {kind:?}");
        }

        // Rescan events have no paths and must always trigger a reload.
        let rescan = notify::Event::new(EventKind::Other).set_flag(Flag::Rescan);
        assert!(is_relevant_event(root, root, &rescan));
    }

    #[test]
    fn debounce_loop_coalesces_burst_and_deduplicates_unread_events() {
        let (sig_tx, sig_rx) = mpsc::channel();
        let (out_tx, out_rx) = mpsc::sync_channel(1);
        let handle = thread::spawn(move || {
            debounce_loop(&sig_rx, &out_tx, Duration::from_millis(40));
        });

        // Rapid burst -> single event after quiet window.
        for _ in 0..10 {
            sig_tx.send(Signal::Activity).expect("send activity");
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            out_rx.recv_timeout(Duration::from_secs(2)),
            Ok(WatchEvent::DataChanged)
        );
        thread::sleep(Duration::from_millis(80));
        assert!(out_rx.try_recv().is_err(), "burst must emit only once");

        // Two separate bursts without draining -> deduplicated to 1 unread event.
        sig_tx.send(Signal::Activity).expect("send burst 1");
        thread::sleep(Duration::from_millis(90));
        sig_tx.send(Signal::Activity).expect("send burst 2");
        thread::sleep(Duration::from_millis(90));

        assert_eq!(out_rx.try_recv(), Ok(WatchEvent::DataChanged));
        assert!(
            out_rx.try_recv().is_err(),
            "unread events must be deduplicated"
        );

        sig_tx.send(Signal::Stop).expect("send stop");
        handle.join().expect("worker joined cleanly");
    }

    #[test]
    fn debounce_loop_stop_wakes_immediately_during_long_debounce() {
        let (sig_tx, sig_rx) = mpsc::channel();
        let (out_tx, _out_rx) = mpsc::sync_channel(1);
        let handle = thread::spawn(move || {
            debounce_loop(&sig_rx, &out_tx, Duration::from_secs(60));
        });

        sig_tx.send(Signal::Activity).expect("enter debounce wait");
        thread::sleep(Duration::from_millis(20));

        let started = Instant::now();
        sig_tx.send(Signal::Stop).expect("send stop");
        handle.join().expect("worker joined cleanly");
        assert!(
            started.elapsed() < Duration::from_millis(250),
            "stop signal took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn debounce_loop_zero_duration_emits_immediately() {
        let (sig_tx, sig_rx) = mpsc::channel();
        let (out_tx, out_rx) = mpsc::sync_channel(1);
        let handle = thread::spawn(move || {
            debounce_loop(&sig_rx, &out_tx, Duration::ZERO);
        });

        sig_tx.send(Signal::Activity).expect("send activity");
        assert_eq!(
            out_rx.recv_timeout(Duration::from_millis(250)),
            Ok(WatchEvent::DataChanged)
        );

        sig_tx.send(Signal::Stop).expect("send stop");
        handle.join().expect("worker joined cleanly");
    }
}
