//! Single-instance election and IPC.
//!
//! The first process becomes the primary; later launches forward their intent
//! to it and exit, so e.g. a second `floret` from a launcher opens a new note
//! in the running instance instead of a second tray icon.
//!
//! Election and transport are deliberately separate:
//! - Windows: a session-local named mutex (`Local\<key>`) elects the primary;
//!   messages travel over a named pipe. Pipe names are machine-global, so the
//!   pipe name also carries the session id.
//! - Unix: an exclusive `flock` on `<dir>/<key>.lock` elects the primary;
//!   messages travel over a Unix domain socket at `<dir>/<key>.sock`, where
//!   `<dir>` is `$XDG_RUNTIME_DIR` or else the (per-user on macOS) temp dir.
//!
//! Both election primitives are released by the kernel when a process dies,
//! so a crashed primary never leaves a stale "already running" state behind.
//!
//! Other tools (`floret-cli`) reach a running primary with
//! [`notify_running_primary`], which only connects to the transport and
//! never touches the election, so it can neither become nor block the
//! primary, and it returns at once when nothing listens.
//!
//! Wire format: one compact JSON [`InstanceMessage`] per line (serde_json
//! never emits raw newlines); a connection may carry several lines. A path
//! that is not valid Unicode cannot be a JSON string, so it travels as its
//! raw OS units under a separate name (`open_file_bytes` on Unix,
//! `open_file_wide` on Windows) and arrives as
//! [`InstanceMessage::OpenFile`]; an older primary skips it like any unknown
//! message. The primary bounds every connection in size and time, so a
//! misbehaving peer cannot wedge the listener.

use std::ffi::OsString;
use std::fmt;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::{PlatformError, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstanceRole {
    Primary,
    Secondary,
}

/// Intent forwarded to the primary instance: by a secondary launch of the
/// GUI, or by another tool (`floret-cli`) through
/// [`notify_running_primary`].
///
/// The serialized names are a wire format between possibly different Floret
/// versions (an update can start while the old primary still runs), so they
/// are pinned by a test and must only ever be extended. An older primary
/// logs and skips a message it does not know.
///
/// Note ids travel as plain strings: this crate does not depend on
/// `floret-core`, and the receiver validates them anyway.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstanceMessage {
    /// Bring existing notes to the front.
    Activate,
    NewNote,
    /// Open (import) a Markdown file, e.g. from "Open with Floret".
    OpenFile(std::path::PathBuf),
    /// Another process changed notes or categories on disk: re-read them.
    Reload,
    /// Re-read the notes, then open (or focus) the desktop tile of this note.
    OpenTile(String),
    /// Close the desktop tile of this note, then re-read the notes.
    CloseTile(String),
    /// Re-read the notes, select this one and show the main window.
    FocusNote(String),
    /// Save everything and quit; see [`quit_running_primary`].
    Quit,
}

/// IPC transport used to detect and reach the primary instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstanceTransport {
    /// Per-session named mutex for detection plus a named pipe for messages.
    WindowsNamedPipe,
    /// Unix domain socket in the per-user runtime directory, guarded by `flock`.
    UnixSocket,
}

impl InstanceTransport {
    pub const fn current() -> Self {
        #[cfg(target_os = "windows")]
        {
            Self::WindowsNamedPipe
        }
        #[cfg(not(target_os = "windows"))]
        {
            Self::UnixSocket
        }
    }
}

/// Held for the lifetime of the process; dropping it releases primary status.
pub trait InstanceGuard {
    fn role(&self) -> InstanceRole;
    /// Sends `message` to the primary. Only meaningful for [`InstanceRole::Secondary`].
    fn notify_primary(&self, message: &InstanceMessage) -> Result<()>;
}

/// Per-user instance key so different users on one machine do not collide.
///
/// A user name too long for a key is truncated and tagged with a hash of the
/// full name.
pub fn instance_key(app_id: &str, user: &str) -> String {
    let sanitized: String = user
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let key = format!("{app_id}-{sanitized}");
    if key.len() <= MAX_KEY_LEN {
        return key;
    }
    // Sanitizing turns '-' into '_', so the second '-' keeps a shortened key
    // apart from every name that fits. The hash covers the raw name, which
    // also separates names that sanitize alike.
    let suffix = format!("-{:016x}", fnv1a_64(user.as_bytes()));
    let budget = MAX_KEY_LEN.saturating_sub(app_id.len() + 1 + suffix.len());
    // `sanitized` is ASCII, so every byte index is a char boundary.
    let kept = &sanitized[..budget.min(sanitized.len())];
    format!("{app_id}-{kept}{suffix}")
}

/// 64-bit FNV-1a. Keys must agree between Floret builds, and std's hashers do
/// not promise the same output across Rust releases.
fn fnv1a_64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// How long [`InstanceGuard::notify_primary`] waits for a busy or still
/// starting primary before giving up.
pub const DEFAULT_NOTIFY_TIMEOUT: Duration = Duration::from_secs(3);

/// Longest accepted key: leaves room for the directory in a Unix socket path
/// (`sun_path` holds only 104 bytes on macOS).
const MAX_KEY_LEN: usize = 48;
/// Upper bound for one encoded message.
const MAX_FRAME_BYTES: usize = 64 * 1024;
/// Upper bound for everything one connection may send.
const MAX_CONNECTION_BYTES: usize = 4 * MAX_FRAME_BYTES;
/// How long the primary serves one connection before hanging up on it.
const CONNECTION_DEADLINE: Duration = Duration::from_secs(2);
/// Pause between connection attempts while the primary is starting up.
const CONNECT_RETRY_INTERVAL: Duration = Duration::from_millis(20);
/// Pause between looks whether the primary has quit.
const ELECTION_RETRY_INTERVAL: Duration = Duration::from_millis(50);

/// Single-instance guard backed by [`InstanceTransport::current`].
///
/// As the primary it runs a background listener thread that forwards
/// messages into the [`Receiver`] returned by [`Self::acquire`]. Dropping the
/// guard stops that thread and releases the lock, pipe and socket, so a later
/// [`Self::acquire`] (in this or another process) becomes primary again.
pub struct NativeInstanceGuard {
    role: InstanceRole,
    endpoint: sys::Endpoint,
    /// Present only for [`InstanceRole::Primary`].
    _primary: Option<sys::Primary>,
}

impl NativeInstanceGuard {
    /// Acquires the per-user instance for `app_id` (see [`instance_key`]).
    ///
    /// Returns the receiver for forwarded messages when this process became
    /// the primary, and `None` when another instance already is.
    pub fn acquire(app_id: &str) -> Result<(Self, Option<Receiver<InstanceMessage>>)> {
        Self::acquire_with_key(&instance_key(app_id, &current_user()))
    }

    /// Like [`Self::acquire`] with an explicit key, e.g. a unique one so tests
    /// run in isolation. Keys are 1–48 ASCII letters, digits, `.`, `-` or `_`.
    pub fn acquire_with_key(key: &str) -> Result<(Self, Option<Receiver<InstanceMessage>>)> {
        validate_key(key)?;
        let endpoint = sys::Endpoint::new(key)?;
        let (sender, receiver) = mpsc::channel();
        match sys::Primary::try_acquire(&endpoint, sender)? {
            Some(primary) => {
                tracing::debug!(endpoint = %endpoint, "acquired primary instance");
                let guard = Self {
                    role: InstanceRole::Primary,
                    endpoint,
                    _primary: Some(primary),
                };
                Ok((guard, Some(receiver)))
            }
            None => {
                tracing::debug!(endpoint = %endpoint, "another instance is primary");
                let guard = Self {
                    role: InstanceRole::Secondary,
                    endpoint,
                    _primary: None,
                };
                Ok((guard, None))
            }
        }
    }

    /// Like [`Self::acquire`], but gives a primary that is about to quit up to
    /// `timeout` for that. If it stays, this process is a secondary as usual.
    pub fn acquire_within(
        app_id: &str,
        timeout: Duration,
    ) -> Result<(Self, Option<Receiver<InstanceMessage>>)> {
        Self::acquire_with_key_within(&instance_key(app_id, &current_user()), timeout)
    }

    /// [`Self::acquire_within`] with an explicit key; see
    /// [`Self::acquire_with_key`].
    pub fn acquire_with_key_within(
        key: &str,
        timeout: Duration,
    ) -> Result<(Self, Option<Receiver<InstanceMessage>>)> {
        let deadline = Instant::now() + timeout;
        loop {
            let (guard, receiver) = Self::acquire_with_key(key)?;
            if guard.role == InstanceRole::Primary || Instant::now() >= deadline {
                return Ok((guard, receiver));
            }
            std::thread::sleep(ELECTION_RETRY_INTERVAL);
        }
    }

    /// [`InstanceGuard::notify_primary`] with an explicit timeout covering
    /// both connecting and writing.
    pub fn notify_primary_with_timeout(
        &self,
        message: &InstanceMessage,
        timeout: Duration,
    ) -> Result<()> {
        if self.role != InstanceRole::Secondary {
            return Err(PlatformError::NotSecondary);
        }
        let frame = encode_frame(message)?;
        // The election says a primary exists; it may still be setting up its
        // listener, so wait for it.
        sys::send(&self.endpoint, &frame, timeout, Listener::WaitForIt)?;
        tracing::debug!(?message, "forwarded message to primary instance");
        Ok(())
    }
}

/// Sends `message` to the running primary instance for `app_id` (see
/// [`instance_key`]), if there is one, *without* taking part in the
/// election: no mutex or `flock` is touched, so a tool such as `floret-cli`
/// can never become (or block) the primary.
///
/// Returns `Ok(false)` right away when nothing listens (no primary is
/// running), `Ok(true)` once the message was handed over. Delivery is not
/// processing: an older primary skips messages it does not know.
pub fn notify_running_primary(app_id: &str, message: &InstanceMessage) -> Result<bool> {
    notify_running_primary_with_key(
        &instance_key(app_id, &current_user()),
        message,
        DEFAULT_NOTIFY_TIMEOUT,
    )
}

/// [`notify_running_primary`] with an explicit key (e.g. a unique one so
/// tests run in isolation) and a timeout for a busy primary.
pub fn notify_running_primary_with_key(
    key: &str,
    message: &InstanceMessage,
    timeout: Duration,
) -> Result<bool> {
    validate_key(key)?;
    let frame = encode_frame(message)?;
    let endpoint = sys::Endpoint::new(key)?;
    let delivered = sys::send(&endpoint, &frame, timeout, Listener::GiveUpIfAbsent)?;
    if delivered {
        tracing::debug!(?message, "notified the running primary instance");
    } else {
        tracing::debug!(endpoint = %endpoint, "no primary instance is listening");
    }
    Ok(delivered)
}

/// Asks the running primary for `app_id` to save everything and quit, and
/// waits up to `timeout` until it has. Returns whether none runs any more, so
/// also `true` if there was none.
///
/// A primary from before this message existed ignores it and keeps running.
pub fn quit_running_primary(app_id: &str, timeout: Duration) -> Result<bool> {
    quit_running_primary_with_key(&instance_key(app_id, &current_user()), timeout)
}

/// [`quit_running_primary`] with an explicit key, for tests.
pub fn quit_running_primary_with_key(key: &str, timeout: Duration) -> Result<bool> {
    notify_running_primary_with_key(key, &InstanceMessage::Quit, DEFAULT_NOTIFY_TIMEOUT)?;
    // Being elected is the proof that nobody else is. The guard is dropped
    // right away, so the next one to start can have it.
    let (guard, _) = NativeInstanceGuard::acquire_with_key_within(key, timeout)?;
    Ok(guard.role == InstanceRole::Primary)
}

/// What a sender does when no listener exists at the endpoint yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Listener {
    /// A primary was elected and is about to listen: retry until the
    /// timeout (a secondary launch).
    WaitForIt,
    /// Nobody may be running at all: report it at once (non-electing
    /// notification).
    GiveUpIfAbsent,
}

impl InstanceGuard for NativeInstanceGuard {
    fn role(&self) -> InstanceRole {
        self.role
    }

    fn notify_primary(&self, message: &InstanceMessage) -> Result<()> {
        self.notify_primary_with_timeout(message, DEFAULT_NOTIFY_TIMEOUT)
    }
}

impl fmt::Debug for NativeInstanceGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativeInstanceGuard")
            .field("role", &self.role)
            .field("endpoint", &format_args!("{}", self.endpoint))
            .finish()
    }
}

fn current_user() -> String {
    let primary = if cfg!(target_os = "windows") {
        "USERNAME"
    } else {
        "USER"
    };
    std::env::var(primary)
        .or_else(|_| std::env::var("LOGNAME"))
        .unwrap_or_else(|_| "user".to_owned())
}

/// Keys end up in mutex, pipe and file names, so they are restricted to a
/// charset that is inert in all of them.
fn validate_key(key: &str) -> Result<()> {
    let reason = if key.is_empty() {
        Some("must not be empty")
    } else if key.len() > MAX_KEY_LEN {
        Some("must be at most 48 bytes")
    } else if key.starts_with('.') {
        Some("must not start with '.'")
    } else if !key
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    {
        Some("may only contain ASCII letters, digits, '.', '-' and '_'")
    } else {
        None
    };
    match reason {
        Some(reason) => Err(PlatformError::InvalidArgument {
            what: "instance key",
            value: key.to_owned(),
            reason,
        }),
        None => Ok(()),
    }
}

/// Wire-only spelling of [`InstanceMessage::OpenFile`] for paths that serde
/// refuses. It is not a variant of its own so that receivers handle every
/// path the same way. Sender and receiver share a machine, hence an OS.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum RawPathMessage {
    #[cfg(unix)]
    OpenFileBytes(Vec<u8>),
    /// UTF-16 units, which may include unpaired surrogates.
    #[cfg(windows)]
    OpenFileWide(Vec<u16>),
}

impl RawPathMessage {
    fn open_file(path: &Path) -> Self {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt as _;
            Self::OpenFileBytes(path.as_os_str().as_bytes().to_vec())
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt as _;
            Self::OpenFileWide(path.as_os_str().encode_wide().collect())
        }
    }
}

impl From<RawPathMessage> for InstanceMessage {
    fn from(message: RawPathMessage) -> Self {
        match message {
            #[cfg(unix)]
            RawPathMessage::OpenFileBytes(bytes) => {
                use std::os::unix::ffi::OsStringExt as _;
                Self::OpenFile(OsString::from_vec(bytes).into())
            }
            #[cfg(windows)]
            RawPathMessage::OpenFileWide(units) => {
                use std::os::windows::ffi::OsStringExt as _;
                Self::OpenFile(OsString::from_wide(&units).into())
            }
        }
    }
}

fn encode_frame(message: &InstanceMessage) -> Result<Vec<u8>> {
    let mut frame = match message {
        InstanceMessage::OpenFile(path) if path.to_str().is_none() => {
            serde_json::to_vec(&RawPathMessage::open_file(path))?
        }
        _ => serde_json::to_vec(message)?,
    };
    if frame.len() >= MAX_FRAME_BYTES {
        return Err(PlatformError::InvalidArgument {
            what: "instance message",
            value: format!("{} bytes", frame.len()),
            reason: "exceeds the 64 KiB frame limit",
        });
    }
    frame.push(b'\n');
    Ok(frame)
}

/// Decodes every complete (newline-terminated) frame. Malformed frames and a
/// trailing partial frame (the peer stalled or hit the size cap) are logged
/// and skipped, so one bad message never hides the others.
fn decode_frames(bytes: &[u8]) -> Vec<InstanceMessage> {
    let complete = match bytes.iter().rposition(|&byte| byte == b'\n') {
        Some(end) => &bytes[..end],
        None => &[][..],
    };
    let partial = bytes.len() - complete.len();
    if partial > 1 {
        tracing::warn!(bytes = partial - 1, "dropping incomplete instance message");
    }
    complete
        .split(|&byte| byte == b'\n')
        .filter(|line| !line.is_empty())
        .filter_map(|line| match decode_frame(line) {
            Ok(message) => Some(message),
            Err(err) => {
                tracing::warn!(%err, "ignoring malformed instance message");
                None
            }
        })
        .collect()
}

fn decode_frame(line: &[u8]) -> serde_json::Result<InstanceMessage> {
    serde_json::from_slice(line).or_else(|err| {
        serde_json::from_slice::<RawPathMessage>(line)
            .map(InstanceMessage::from)
            // The first error names what a regular message got wrong.
            .map_err(|_| err)
    })
}

fn dispatch(bytes: &[u8], sender: &Sender<InstanceMessage>) {
    for message in decode_frames(bytes) {
        tracing::debug!(?message, "received message from secondary instance");
        if sender.send(message).is_err() {
            // The app dropped the receiver; keep serving so secondaries do
            // not time out, but there is no one left to tell.
            tracing::debug!("instance message receiver dropped; discarding");
            return;
        }
    }
}

fn timed_out(
    context: &str,
    timeout: Duration,
    last_error: Option<std::io::Error>,
) -> std::io::Error {
    let detail = last_error.map(|err| format!(": {err}")).unwrap_or_default();
    std::io::Error::new(
        std::io::ErrorKind::TimedOut,
        format!("{context} within {timeout:?}{detail}"),
    )
}

/// Whether a fallback instance directory may hold the lock file and socket:
/// a real directory (not a symlink) that `our_uid` owns and nobody else can
/// read, write or enter. In a shared `/tmp` anything else may have been
/// planted by another user to hijack or block the election.
///
/// Platform-neutral so the rule is unit-tested on every CI runner.
#[cfg_attr(not(unix), allow(dead_code))]
fn is_private_dir(is_dir: bool, owner: u32, mode: u32, our_uid: u32) -> bool {
    is_dir && owner == our_uid && mode & 0o077 == 0
}

/// Where the Unix primary listens for `key` (for diagnostics and tests).
#[cfg(unix)]
pub fn unix_socket_path(key: &str) -> Result<std::path::PathBuf> {
    validate_key(key)?;
    Ok(sys::Endpoint::new(key)?.socket_path().to_owned())
}

// ---------------------------------------------------------------------------
// Unix: flock election + Unix domain socket
// ---------------------------------------------------------------------------

#[cfg(unix)]
mod sys {
    use std::fmt;
    use std::fs::{self, File, OpenOptions, TryLockError};
    use std::io::{self, Read, Write};
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::Sender;
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use super::{
        CONNECT_RETRY_INTERVAL, CONNECTION_DEADLINE, InstanceMessage, Listener,
        MAX_CONNECTION_BYTES, dispatch, timed_out,
    };
    use crate::{PlatformError, Result};

    /// `sun_path` capacity minus its NUL terminator.
    #[cfg(target_os = "macos")]
    const MAX_SOCKET_PATH: usize = 103;
    #[cfg(not(target_os = "macos"))]
    const MAX_SOCKET_PATH: usize = 107;

    /// Election retries when the lock file is replaced under us.
    const LOCK_ATTEMPTS: usize = 16;
    /// Pause after a failed `accept` (e.g. out of file descriptors) so the
    /// listener does not spin.
    const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);

    #[derive(Debug)]
    pub(super) struct Endpoint {
        lock_path: PathBuf,
        socket_path: PathBuf,
    }

    impl Endpoint {
        pub(super) fn new(key: &str) -> Result<Self> {
            let dir = instance_dir()?;
            let socket_path = dir.join(format!("{key}.sock"));
            if socket_path.as_os_str().len() > MAX_SOCKET_PATH {
                return Err(PlatformError::InvalidArgument {
                    what: "instance socket path",
                    value: socket_path.display().to_string(),
                    reason: "exceeds the platform's Unix socket path limit",
                });
            }
            Ok(Self {
                lock_path: dir.join(format!("{key}.lock")),
                socket_path,
            })
        }

        pub(super) fn socket_path(&self) -> &Path {
            &self.socket_path
        }
    }

    /// The directory holding the lock file and socket.
    ///
    /// `$XDG_RUNTIME_DIR` is per-user, mode 0700 and wiped at logout. Without
    /// it (macOS never has one; minimal Linux sessions may not) the temp dir
    /// is used, which on Linux is the world-writable `/tmp`: there another
    /// user could pre-create `<key>.lock` or `<key>.sock` to block or hijack
    /// the election. So the fallback is a `floret-<uid>` subdirectory that
    /// must be a real directory owned by us with mode 0700.
    fn instance_dir() -> Result<PathBuf> {
        if let Some(dir) = dirs::runtime_dir() {
            return Ok(dir);
        }
        let temp = std::env::temp_dir();
        let uid = effective_uid(&temp)?;
        // macOS gives every user a private 0700 `$TMPDIR` (`/var/folders/.../T`).
        // Reusing it directly avoids spending 11 bytes of the 103-byte `sun_path`
        // budget on a redundant `floret-<uid>` subdirectory.
        let temp_clean = temp.components().as_path();
        if let Ok(meta) = fs::symlink_metadata(temp_clean)
            && super::is_private_dir(meta.file_type().is_dir(), meta.uid(), meta.mode(), uid)
        {
            return Ok(temp_clean.to_path_buf());
        }
        let dir = temp_clean.join(format!("floret-{uid}"));
        match fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err.into()),
        }
        // `symlink_metadata`: a symlink planted at the path is rejected, not
        // followed.
        let meta = fs::symlink_metadata(&dir)?;
        if !super::is_private_dir(meta.file_type().is_dir(), meta.uid(), meta.mode(), uid) {
            return Err(PlatformError::InvalidArgument {
                what: "instance directory",
                value: dir.display().to_string(),
                reason: "is not a private directory owned by the current user",
            });
        }
        Ok(dir)
    }

    /// The effective uid, as the owner of a file this process just created
    /// (std has no `geteuid`, and this crate links no libc bindings).
    /// `create_new` never follows or reuses a planted file.
    fn effective_uid(temp: &Path) -> Result<u32> {
        static PROBE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let pid = std::process::id();
        for _ in 0..32 {
            let seq = PROBE_SEQ.fetch_add(1, Ordering::Relaxed);
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.subsec_nanos());
            let probe = temp.join(format!(".floret-uid-{pid}-{seq}-{nanos}"));
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&probe)
            {
                Ok(file) => {
                    let uid = file.metadata().map(|meta| meta.uid());
                    drop(file);
                    if let Err(err) = fs::remove_file(&probe) {
                        tracing::debug!(%err, path = %probe.display(), "could not remove uid probe");
                    }
                    return Ok(uid?);
                }
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err.into()),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not allocate a unique uid probe file",
        )
        .into())
    }

    impl fmt::Display for Endpoint {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "{}", self.socket_path.display())
        }
    }

    /// An exclusively locked lock file. On drop it is unlinked *while still
    /// locked* and only then unlocked (by closing it).
    #[derive(Debug)]
    struct LockFile {
        path: PathBuf,
        _file: File,
    }

    impl Drop for LockFile {
        fn drop(&mut self) {
            if let Err(err) = fs::remove_file(&self.path)
                && err.kind() != io::ErrorKind::NotFound
            {
                tracing::warn!(%err, path = %self.path.display(), "failed to remove instance lock file");
            }
        }
    }

    /// Takes the exclusive lock, or returns `None` if another process holds it.
    ///
    /// Because releasing unlinks the file, a contender may lock an inode that
    /// was just unlinked; it detects that by comparing the locked inode with
    /// the one now at `path`, and retries on the new file.
    fn lock_exclusive(path: &Path) -> Result<Option<LockFile>> {
        for _ in 0..LOCK_ATTEMPTS {
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .open(path)?;
            match file.try_lock() {
                Ok(()) => {}
                Err(TryLockError::WouldBlock) => return Ok(None),
                Err(TryLockError::Error(err)) => return Err(err.into()),
            }
            let locked = file.metadata()?;
            match fs::metadata(path) {
                Ok(current) if current.dev() == locked.dev() && current.ino() == locked.ino() => {
                    return Ok(Some(LockFile {
                        path: path.to_owned(),
                        _file: file,
                    }));
                }
                Ok(_) => {}
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => return Err(err.into()),
            }
        }
        Err(io::Error::other("instance lock file kept changing during election").into())
    }

    /// The bound socket file, unlinked on drop.
    #[derive(Debug)]
    struct SocketFile(PathBuf);

    impl Drop for SocketFile {
        fn drop(&mut self) {
            if let Err(err) = fs::remove_file(&self.0)
                && err.kind() != io::ErrorKind::NotFound
            {
                tracing::warn!(%err, path = %self.0.display(), "failed to remove instance socket");
            }
        }
    }

    #[derive(Debug)]
    pub(super) struct Primary {
        shutdown: Arc<AtomicBool>,
        listener: Option<JoinHandle<()>>,
        // Field order is drop order: stop the listener (in `Drop`), unlink the
        // socket, then release the lock.
        socket: SocketFile,
        _lock: LockFile,
    }

    impl Primary {
        pub(super) fn try_acquire(
            endpoint: &Endpoint,
            sender: Sender<InstanceMessage>,
        ) -> Result<Option<Self>> {
            let Some(lock) = lock_exclusive(&endpoint.lock_path)? else {
                return Ok(None);
            };

            // Only the lock holder binds the socket, so a file at the path is
            // a leftover from a primary that crashed.
            match fs::remove_file(&endpoint.socket_path) {
                Ok(()) => tracing::debug!("removed stale instance socket"),
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => return Err(err.into()),
            }
            let listener = UnixListener::bind(&endpoint.socket_path)?;
            let socket = SocketFile(endpoint.socket_path.clone());
            // Matters for the shared temp-dir fallback; runtime dirs are private.
            fs::set_permissions(&socket.0, fs::Permissions::from_mode(0o600))?;

            let shutdown = Arc::new(AtomicBool::new(false));
            let thread = thread::Builder::new()
                .name("floret-instance-ipc".to_owned())
                .spawn({
                    let shutdown = Arc::clone(&shutdown);
                    move || serve(&listener, &shutdown, &sender)
                })?;
            Ok(Some(Self {
                shutdown,
                listener: Some(thread),
                socket,
                _lock: lock,
            }))
        }
    }

    impl Drop for Primary {
        fn drop(&mut self) {
            self.shutdown.store(true, Ordering::Release);
            let Some(thread) = self.listener.take() else {
                return;
            };
            // `accept` has no portable cancellation; a throwaway connection
            // wakes it so the thread observes the flag and exits.
            match UnixStream::connect(&self.socket.0) {
                Ok(_wake) => {
                    if thread.join().is_err() {
                        tracing::error!("instance listener thread panicked");
                    }
                }
                Err(err) => {
                    // Joining would block forever; the detached thread holds
                    // only the (already unreachable) listener and ends with
                    // the process.
                    tracing::warn!(%err, "could not wake instance listener; detaching it");
                }
            }
        }
    }

    fn serve(listener: &UnixListener, shutdown: &AtomicBool, sender: &Sender<InstanceMessage>) {
        for stream in listener.incoming() {
            if shutdown.load(Ordering::Acquire) {
                break;
            }
            match stream {
                Ok(mut stream) => dispatch(&read_connection(&mut stream), sender),
                Err(err) => {
                    tracing::warn!(%err, "failed to accept instance connection");
                    thread::sleep(ACCEPT_BACKOFF);
                }
            }
        }
    }

    /// Reads until EOF, the size cap or the deadline, whichever comes first.
    fn read_connection(stream: &mut UnixStream) -> Vec<u8> {
        let deadline = Instant::now() + CONNECTION_DEADLINE;
        let mut bytes = Vec::new();
        let mut chunk = [0u8; 4096];
        while bytes.len() < MAX_CONNECTION_BYTES {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            // On macOS (XNU), `setsockopt(SO_RCVTIMEO)` returns `EINVAL` on a
            // Unix domain socket once the peer has already closed its side,
            // even while queued bytes are still waiting to be read. Ignore
            // errors here so `read()` still drains the receive buffer to EOF;
            // live silent peers remain connected, so their timeout still applies.
            if let Err(err) = stream.set_read_timeout(Some(remaining)) {
                tracing::trace!(%err, "set_read_timeout skipped on instance stream");
            }
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => {
                    let take = read.min(MAX_CONNECTION_BYTES - bytes.len());
                    bytes.extend_from_slice(&chunk[..take]);
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(err) => {
                    tracing::debug!(%err, "instance connection ended early");
                    break;
                }
            }
        }
        bytes
    }

    /// Connects and writes `frame`. `Ok(false)` only with
    /// [`Listener::GiveUpIfAbsent`] when no socket accepts connections.
    pub(super) fn send(
        endpoint: &Endpoint,
        frame: &[u8],
        timeout: Duration,
        listener: Listener,
    ) -> Result<bool> {
        let deadline = Instant::now() + timeout;
        let mut stream = loop {
            match UnixStream::connect(&endpoint.socket_path) {
                Ok(stream) => break stream,
                // No socket file, or a stale one left by a crashed primary.
                Err(err)
                    if listener == Listener::GiveUpIfAbsent
                        && matches!(
                            err.kind(),
                            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                        ) =>
                {
                    return Ok(false);
                }
                // The primary holds the lock but has not bound its socket yet
                // (or is shutting down): retry until the deadline.
                Err(err)
                    if matches!(
                        err.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                    ) =>
                {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Err(timed_out(
                            "primary instance did not accept a connection",
                            timeout,
                            Some(err),
                        )
                        .into());
                    }
                    thread::sleep(CONNECT_RETRY_INTERVAL.min(remaining));
                }
                Err(err) => return Err(err.into()),
            }
        };
        let remaining = deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1));
        stream.set_write_timeout(Some(remaining))?;
        stream.write_all(frame)?;
        stream.flush()?;
        Ok(true)
    }
}

// ---------------------------------------------------------------------------
// Windows: named mutex election + overlapped named pipe
// ---------------------------------------------------------------------------

#[cfg(target_os = "windows")]
mod sys {
    use std::fmt;
    use std::io;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::ptr;
    use std::sync::Arc;
    use std::sync::mpsc::Sender;
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::{
        ERROR_ALREADY_EXISTS, ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING,
        ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, FALSE, GENERIC_WRITE, HANDLE,
        INVALID_HANDLE_VALUE, SetLastError, TRUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_SHARE_NONE,
        OPEN_EXISTING, PIPE_ACCESS_INBOUND, ReadFile, SECURITY_IDENTIFICATION,
        SECURITY_SQOS_PRESENT, WriteFile,
    };
    use windows_sys::Win32::System::IO::{
        CancelIoEx, GetOverlappedResult, OVERLAPPED, OVERLAPPED_0,
    };
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
        PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT, WaitNamedPipeW,
    };
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    use windows_sys::Win32::System::Threading::{
        CreateEventW, CreateMutexW, INFINITE, ResetEvent, SetEvent, WaitForMultipleObjects,
        WaitForSingleObject,
    };

    use super::{
        CONNECT_RETRY_INTERVAL, CONNECTION_DEADLINE, InstanceMessage, Listener,
        MAX_CONNECTION_BYTES, dispatch, timed_out,
    };
    use crate::Result;
    use crate::win32::to_wide;

    /// Inbound buffer; every frame fits, so writers never wait for the reader.
    const PIPE_BUFFER_BYTES: u32 = 64 * 1024;
    const READ_CHUNK_BYTES: usize = 4096;
    /// Pause after an unexpected pipe error so the listener does not spin.
    const ERROR_BACKOFF: Duration = Duration::from_millis(100);

    pub(super) struct Endpoint {
        mutex_name: Vec<u16>,
        pipe_name: Vec<u16>,
        display: String,
    }

    impl Endpoint {
        pub(super) fn new(key: &str) -> Result<Self> {
            let session = current_session_id()?;
            let pipe = format!(r"\\.\pipe\{key}-{session}");
            Ok(Self {
                mutex_name: to_wide(format!(r"Local\{key}")),
                pipe_name: to_wide(&pipe),
                display: pipe,
            })
        }
    }

    impl fmt::Display for Endpoint {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(&self.display)
        }
    }

    fn current_session_id() -> io::Result<u32> {
        let mut session = 0;
        // SAFETY: `session` is a valid out-pointer for the duration of the call.
        if unsafe { ProcessIdToSessionId(std::process::id(), &mut session) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(session)
    }

    fn raw_os_error_is(err: &io::Error, code: u32) -> bool {
        // WIN32_ERROR codes are small positive values, so the cast is lossless.
        err.raw_os_error() == Some(code as i32)
    }

    fn millis(timeout: Duration) -> u32 {
        // Saturate below INFINITE, which would mean "no timeout".
        u32::try_from(timeout.as_millis()).map_or(INFINITE - 1, |ms| ms.min(INFINITE - 1))
    }

    /// Creates the named mutex, or returns `None` if it already existed (that
    /// is, another process of this session is the primary).
    fn create_unique_mutex(name: &[u16]) -> io::Result<Option<OwnedHandle>> {
        // SAFETY: plain thread-local error slot write. Cleared so a stale
        // ERROR_ALREADY_EXISTS can never be misread below.
        unsafe { SetLastError(0) };
        // SAFETY: `name` is NUL-terminated and outlives the call; null
        // attributes select the default security descriptor.
        let raw = unsafe { CreateMutexW(ptr::null(), FALSE, name.as_ptr()) };
        // Read before anything else: ERROR_ALREADY_EXISTS accompanies a valid handle.
        let error = io::Error::last_os_error();
        if raw.is_null() {
            return Err(error);
        }
        // SAFETY: `raw` is a freshly returned, non-null handle owned by us.
        let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
        if raw_os_error_is(&error, ERROR_ALREADY_EXISTS) {
            // Close our reference at once: holding it would keep the mutex
            // alive after the primary exits and fool later launches.
            drop(handle);
            return Ok(None);
        }
        Ok(Some(handle))
    }

    /// A manual-reset, initially non-signaled event.
    fn create_event() -> io::Result<OwnedHandle> {
        // SAFETY: null attributes and name are permitted.
        let raw = unsafe { CreateEventW(ptr::null(), TRUE, FALSE, ptr::null()) };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: freshly returned, non-null handle owned by us.
        Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
    }

    fn create_pipe(name: &[u16]) -> io::Result<OwnedHandle> {
        // FIRST_PIPE_INSTANCE fails if anyone (e.g. a squatter) already
        // created a pipe with this name, instead of silently sharing it.
        let open_mode = PIPE_ACCESS_INBOUND | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE;
        let pipe_mode =
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
        // SAFETY: `name` is NUL-terminated and outlives the call. Null
        // attributes select the default DACL, which grants write access only
        // to the owner, SYSTEM and administrators. One instance suffices:
        // it is reused after every client via DisconnectNamedPipe.
        let raw = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                open_mode,
                pipe_mode,
                1,
                0,
                PIPE_BUFFER_BYTES,
                0,
                ptr::null(),
            )
        };
        if raw == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: freshly returned, valid handle owned by us.
        Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
    }

    enum Outcome {
        Completed(u32),
        Shutdown,
        TimedOut,
    }

    /// Runs one overlapped operation on `handle` to completion, or cancels it
    /// when `shutdown` is signaled or `timeout` elapses.
    ///
    /// `start` must issue exactly one operation on `handle` with the given
    /// `OVERLAPPED` and return its `BOOL`. Every buffer it hands to the kernel
    /// must outlive this call: on every path out of here (completion, failure
    /// to start, or cancellation followed by a blocking wait) the kernel no
    /// longer references the `OVERLAPPED` or the buffer.
    fn run_overlapped(
        handle: HANDLE,
        event: &OwnedHandle,
        shutdown: Option<&OwnedHandle>,
        timeout: Option<Duration>,
        start: impl FnOnce(*mut OVERLAPPED) -> i32,
    ) -> io::Result<Outcome> {
        let event = event.as_raw_handle();
        // SAFETY: `event` is a valid event handle; operations do not all
        // document resetting it, so do it explicitly.
        unsafe { ResetEvent(event) };
        let mut overlapped = OVERLAPPED {
            Internal: 0,
            InternalHigh: 0,
            Anonymous: OVERLAPPED_0 {
                Pointer: ptr::null_mut(),
            },
            hEvent: event,
        };
        // Only this raw pointer is used from here on: the kernel may write
        // through it concurrently while the operation is pending.
        let overlapped = ptr::addr_of_mut!(overlapped);

        if start(overlapped) == 0 {
            let err = io::Error::last_os_error();
            if !raw_os_error_is(&err, ERROR_IO_PENDING) {
                // The operation never started; nothing references `overlapped`.
                return Err(err);
            }
        }

        let handles: Vec<HANDLE> = std::iter::once(event)
            .chain(shutdown.map(AsRawHandle::as_raw_handle))
            .collect();
        let wait_ms = timeout.map_or(INFINITE, millis);
        // SAFETY: `handles` holds 1 or 2 valid handles for the call's duration.
        let wait = unsafe {
            WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), FALSE, wait_ms)
        };
        // `None` = the operation completed; anything else means stop waiting.
        let stop = match wait {
            WAIT_OBJECT_0 => Ok(None),
            WAIT_TIMEOUT => Ok(Some(Outcome::TimedOut)),
            signaled if signaled == WAIT_OBJECT_0 + 1 => Ok(Some(Outcome::Shutdown)),
            _ => Err(io::Error::last_os_error()),
        };
        if !matches!(stop, Ok(None)) {
            // SAFETY: cancels only the operation that uses `overlapped`.
            unsafe { CancelIoEx(handle, overlapped) };
        }

        let mut transferred = 0;
        // SAFETY: `overlapped` belongs to the operation on `handle`; bWait=TRUE
        // blocks until the kernel is done with it, completed or cancelled.
        let finished = unsafe { GetOverlappedResult(handle, overlapped, &mut transferred, TRUE) };
        match stop? {
            // Whatever raced the cancellation is discarded: we are stopping.
            Some(outcome) => Ok(outcome),
            None if finished == 0 => Err(io::Error::last_os_error()),
            None => Ok(Outcome::Completed(transferred)),
        }
    }

    pub(super) struct Primary {
        shutdown: Arc<OwnedHandle>,
        listener: Option<JoinHandle<()>>,
        // Released last, after the listener closed the pipe.
        _mutex: OwnedHandle,
    }

    impl Primary {
        pub(super) fn try_acquire(
            endpoint: &Endpoint,
            sender: Sender<InstanceMessage>,
        ) -> Result<Option<Self>> {
            let Some(mutex) = create_unique_mutex(&endpoint.mutex_name)? else {
                return Ok(None);
            };
            // Created here rather than on the thread so failures surface to
            // the caller instead of a silently dead listener.
            let pipe = create_pipe(&endpoint.pipe_name)?;
            let io_event = create_event()?;
            let shutdown = Arc::new(create_event()?);
            let thread = thread::Builder::new()
                .name("floret-instance-ipc".to_owned())
                .spawn({
                    let shutdown = Arc::clone(&shutdown);
                    move || serve(&pipe, &io_event, &shutdown, &sender)
                })?;
            Ok(Some(Self {
                shutdown,
                listener: Some(thread),
                _mutex: mutex,
            }))
        }
    }

    impl Drop for Primary {
        fn drop(&mut self) {
            let Some(thread) = self.listener.take() else {
                return;
            };
            // SAFETY: valid event handle owned by `self.shutdown`.
            if unsafe { SetEvent(self.shutdown.as_raw_handle()) } == 0 {
                let err = io::Error::last_os_error();
                tracing::warn!(%err, "could not signal instance listener; detaching it");
                return;
            }
            if thread.join().is_err() {
                tracing::error!("instance listener thread panicked");
            }
        }
    }

    fn serve(
        pipe: &OwnedHandle,
        io_event: &OwnedHandle,
        shutdown: &OwnedHandle,
        sender: &Sender<InstanceMessage>,
    ) {
        let handle = pipe.as_raw_handle();
        loop {
            // SAFETY (closure): valid pipe handle; `run_overlapped` keeps the
            // OVERLAPPED alive until the operation finishes.
            let connected = run_overlapped(
                handle,
                io_event,
                Some(shutdown),
                None,
                |overlapped| unsafe { ConnectNamedPipe(handle, overlapped) },
            );
            match connected {
                Ok(Outcome::Completed(_)) => {}
                // A client connected between creation/disconnect and this call.
                Err(err) if raw_os_error_is(&err, ERROR_PIPE_CONNECTED) => {}
                // It also already closed; what it wrote may still be buffered.
                Err(err) if raw_os_error_is(&err, ERROR_NO_DATA) => {}
                Ok(Outcome::Shutdown | Outcome::TimedOut) => return,
                Err(err) => {
                    tracing::warn!(%err, "failed to accept instance connection");
                    disconnect(handle);
                    if wait_for(shutdown, ERROR_BACKOFF) {
                        return;
                    }
                    continue;
                }
            }

            match read_connection(handle, io_event, shutdown) {
                Ok(Some(bytes)) => dispatch(&bytes, sender),
                Ok(None) => return,
                Err(err) => tracing::warn!(%err, "failed to read instance connection"),
            }
            disconnect(handle);
        }
    }

    fn disconnect(pipe: HANDLE) {
        // SAFETY: valid pipe handle; drops the client so the instance can
        // accept the next one.
        if unsafe { DisconnectNamedPipe(pipe) } == 0 {
            let err = io::Error::last_os_error();
            tracing::debug!(%err, "DisconnectNamedPipe failed");
        }
    }

    /// Returns `true` if `event` became signaled within `timeout`.
    fn wait_for(event: &OwnedHandle, timeout: Duration) -> bool {
        // SAFETY: valid event handle.
        unsafe { WaitForSingleObject(event.as_raw_handle(), millis(timeout)) == WAIT_OBJECT_0 }
    }

    /// Reads until the client closes, the size cap or the deadline. `None`
    /// means shutdown was requested.
    fn read_connection(
        pipe: HANDLE,
        io_event: &OwnedHandle,
        shutdown: &OwnedHandle,
    ) -> io::Result<Option<Vec<u8>>> {
        let deadline = Instant::now() + CONNECTION_DEADLINE;
        let mut bytes = Vec::new();
        let mut chunk = vec![0u8; READ_CHUNK_BYTES];
        while bytes.len() < MAX_CONNECTION_BYTES {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                tracing::debug!("instance connection exceeded its deadline");
                break;
            }
            let buffer = chunk.as_mut_ptr();
            // SAFETY (closure): `chunk` outlives `run_overlapped`, which only
            // returns once the kernel stopped writing into it.
            let read = run_overlapped(
                pipe,
                io_event,
                Some(shutdown),
                Some(remaining),
                |overlapped| unsafe {
                    ReadFile(
                        pipe,
                        buffer,
                        READ_CHUNK_BYTES as u32,
                        ptr::null_mut(),
                        overlapped,
                    )
                },
            );
            match read {
                Ok(Outcome::Completed(read)) => {
                    let take = (read as usize).min(MAX_CONNECTION_BYTES - bytes.len());
                    bytes.extend_from_slice(&chunk[..take]);
                }
                Ok(Outcome::Shutdown) => return Ok(None),
                Ok(Outcome::TimedOut) => {
                    tracing::debug!("instance connection exceeded its deadline");
                    break;
                }
                // The client closed its end: regular end of stream.
                Err(err) if raw_os_error_is(&err, ERROR_BROKEN_PIPE) => break,
                Err(err) => return Err(err),
            }
        }
        Ok(Some(bytes))
    }

    /// Opens the client end of the pipe. `Ok(None)` only with
    /// [`Listener::GiveUpIfAbsent`] when no pipe of that name exists. A busy
    /// pipe (the primary is serving another client, or between two clients)
    /// is always waited for: it proves a primary is running.
    fn connect_client(
        name: &[u16],
        deadline: Instant,
        timeout: Duration,
        listener: Listener,
    ) -> io::Result<Option<OwnedHandle>> {
        loop {
            // SECURITY_IDENTIFICATION: should a squatter ever own the pipe, it
            // may identify but never impersonate this process.
            let flags = FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION;
            // SAFETY: `name` is NUL-terminated and outlives the call; null
            // security attributes and template handle are permitted.
            let raw = unsafe {
                CreateFileW(
                    name.as_ptr(),
                    GENERIC_WRITE,
                    FILE_SHARE_NONE,
                    ptr::null(),
                    OPEN_EXISTING,
                    flags,
                    ptr::null_mut(),
                )
            };
            if raw != INVALID_HANDLE_VALUE {
                // SAFETY: freshly opened, valid handle owned by us.
                return Ok(Some(unsafe { OwnedHandle::from_raw_handle(raw) }));
            }
            let err = io::Error::last_os_error();
            if listener == Listener::GiveUpIfAbsent && raw_os_error_is(&err, ERROR_FILE_NOT_FOUND) {
                return Ok(None);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(timed_out(
                    "primary instance did not accept a connection",
                    timeout,
                    Some(err),
                ));
            }
            if raw_os_error_is(&err, ERROR_PIPE_BUSY) {
                // The instance is serving another client. The result does not
                // matter: the loop re-checks the deadline either way.
                // SAFETY: `name` is NUL-terminated and outlives the call.
                unsafe { WaitNamedPipeW(name.as_ptr(), millis(remaining).max(1)) };
            } else if raw_os_error_is(&err, ERROR_FILE_NOT_FOUND) {
                // The primary owns the mutex but has not created its pipe yet.
                thread::sleep(CONNECT_RETRY_INTERVAL.min(remaining));
            } else {
                return Err(err);
            }
        }
    }

    /// Connects and writes `frame`. `Ok(false)` only with
    /// [`Listener::GiveUpIfAbsent`] when no primary's pipe exists.
    pub(super) fn send(
        endpoint: &Endpoint,
        frame: &[u8],
        timeout: Duration,
        listener: Listener,
    ) -> Result<bool> {
        let deadline = Instant::now() + timeout;
        let Some(pipe) = connect_client(&endpoint.pipe_name, deadline, timeout, listener)? else {
            return Ok(false);
        };
        let handle = pipe.as_raw_handle();
        let event = create_event()?;
        let mut written = 0;
        while written < frame.len() {
            let rest = &frame[written..];
            let remaining = deadline.saturating_duration_since(Instant::now());
            // SAFETY (closure): `frame` outlives `run_overlapped`, which only
            // returns once the kernel stopped reading from it.
            let outcome =
                run_overlapped(handle, &event, None, Some(remaining), |overlapped| unsafe {
                    WriteFile(
                        handle,
                        rest.as_ptr(),
                        rest.len() as u32,
                        ptr::null_mut(),
                        overlapped,
                    )
                })?;
            match outcome {
                Outcome::Completed(0) => {
                    return Err(io::Error::from(io::ErrorKind::WriteZero).into());
                }
                Outcome::Completed(count) => written += count as usize,
                Outcome::Shutdown | Outcome::TimedOut => {
                    return Err(timed_out(
                        "primary instance did not read the message",
                        timeout,
                        None,
                    )
                    .into());
                }
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn instance_key_is_sanitized() {
        assert_eq!(instance_key("floret", r"CORP\huly x"), "floret-CORP_huly_x");
    }

    #[test]
    fn keys_that_fit_are_left_alone() {
        let user = "u".repeat(MAX_KEY_LEN - "floret-".len());
        assert_eq!(instance_key("floret", &user), format!("floret-{user}"));
    }

    #[test]
    fn long_user_names_still_give_a_valid_and_stable_key() {
        let user = "a".repeat(60);
        let key = instance_key("floret", &user);
        validate_key(&key).expect("valid key");
        assert_eq!(key.len(), MAX_KEY_LEN);
        // Pinned: an updated binary must find the older primary.
        assert_eq!(key, "floret-aaaaaaaaaaaaaaaaaaaaaaaa-895a07966195c431");

        // Same prefix, and names that only differ in what sanitizing erases.
        assert_ne!(key, instance_key("floret", &format!("{user}b")));
        let long = "x".repeat(60);
        assert_ne!(
            instance_key("floret", &format!("{long}.")),
            instance_key("floret", &format!("{long} "))
        );
    }

    #[test]
    fn fnv1a_matches_the_published_vectors() {
        assert_eq!(fnv1a_64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a_64(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv1a_64(b"foobar"), 0x8594_4171_f739_67e8);
    }

    #[test]
    fn fallback_instance_dir_must_be_private_to_us() {
        const ME: u32 = 1000;
        assert!(is_private_dir(true, ME, 0o40700, ME));
        assert!(is_private_dir(true, ME, 0o700, ME));
        // Planted by someone else, opened up, or not a directory at all.
        assert!(!is_private_dir(true, 1001, 0o700, ME), "foreign owner");
        assert!(!is_private_dir(true, 0, 0o700, ME), "root-owned");
        assert!(!is_private_dir(true, ME, 0o755, ME), "readable by others");
        assert!(!is_private_dir(true, ME, 0o1777, ME), "world-writable");
        assert!(!is_private_dir(true, ME, 0o720, ME), "group-writable");
        assert!(!is_private_dir(false, ME, 0o700, ME), "symlink or file");
    }

    #[test]
    fn transport_matches_target() {
        let expected = if cfg!(target_os = "windows") {
            InstanceTransport::WindowsNamedPipe
        } else {
            InstanceTransport::UnixSocket
        };
        assert_eq!(InstanceTransport::current(), expected);
    }

    #[test]
    fn default_key_for_the_current_user_is_valid() {
        validate_key(&instance_key("floret", &current_user())).expect("valid key");
    }

    #[test]
    fn key_validation() {
        for valid in ["floret-huly", "a", "dev.floret_1", &"k".repeat(MAX_KEY_LEN)] {
            validate_key(valid).unwrap_or_else(|err| panic!("{valid}: {err}"));
        }
        let too_long = "k".repeat(MAX_KEY_LEN + 1);
        for invalid in ["", ".x", "a/b", r"a\b", "a b", "a:b", too_long.as_str()] {
            assert!(
                matches!(
                    validate_key(invalid),
                    Err(PlatformError::InvalidArgument { .. })
                ),
                "{invalid:?} should be rejected"
            );
            assert!(NativeInstanceGuard::acquire_with_key(invalid).is_err());
        }
    }

    #[test]
    fn wire_format_is_pinned() {
        let cases = [
            (InstanceMessage::Activate, r#""activate""#),
            (InstanceMessage::NewNote, r#""new_note""#),
            (
                InstanceMessage::OpenFile(PathBuf::from("notes/test.md")),
                r#"{"open_file":"notes/test.md"}"#,
            ),
            (InstanceMessage::Reload, r#""reload""#),
            (
                InstanceMessage::OpenTile("0193a4b2-c3d4-7e5f-8a6b-1c2d3e4f5a6b".to_owned()),
                r#"{"open_tile":"0193a4b2-c3d4-7e5f-8a6b-1c2d3e4f5a6b"}"#,
            ),
            (
                InstanceMessage::CloseTile("0193a4b2-c3d4-7e5f-8a6b-1c2d3e4f5a6b".to_owned()),
                r#"{"close_tile":"0193a4b2-c3d4-7e5f-8a6b-1c2d3e4f5a6b"}"#,
            ),
            (
                InstanceMessage::FocusNote("0193a4b2-c3d4-7e5f-8a6b-1c2d3e4f5a6b".to_owned()),
                r#"{"focus_note":"0193a4b2-c3d4-7e5f-8a6b-1c2d3e4f5a6b"}"#,
            ),
            (InstanceMessage::Quit, r#""quit""#),
        ];
        for (message, json) in cases {
            let frame = encode_frame(&message).expect("encode");
            assert_eq!(frame, format!("{json}\n").as_bytes());
            assert_eq!(decode_frames(&frame), [message]);
        }
    }

    #[test]
    fn frames_survive_newlines_inside_paths() {
        let message = InstanceMessage::OpenFile(PathBuf::from("odd\nname.md"));
        let frame = encode_frame(&message).expect("encode");
        assert_eq!(frame.iter().filter(|&&byte| byte == b'\n').count(), 1);
        assert_eq!(decode_frames(&frame), [message]);
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_paths_travel_as_raw_bytes() {
        use std::os::unix::ffi::OsStringExt as _;

        let path = PathBuf::from(OsString::from_vec(b"n\xff\n.md".to_vec()));
        let message = InstanceMessage::OpenFile(path);
        let frame = encode_frame(&message).expect("encode");
        assert_eq!(frame, b"{\"open_file_bytes\":[110,255,10,46,109,100]}\n");
        assert_eq!(decode_frames(&frame), [message]);
    }

    #[cfg(windows)]
    #[test]
    fn paths_with_unpaired_surrogates_travel_as_wide_units() {
        use std::os::windows::ffi::OsStringExt as _;

        let path = PathBuf::from(OsString::from_wide(&[0x6e, 0xd800, 0x2e]));
        let message = InstanceMessage::OpenFile(path);
        let frame = encode_frame(&message).expect("encode");
        assert_eq!(frame, b"{\"open_file_wide\":[110,55296,46]}\n");
        assert_eq!(decode_frames(&frame), [message]);
    }

    #[test]
    fn decoding_skips_garbage_and_partial_frames() {
        let mut bytes = Vec::new();
        bytes.extend(encode_frame(&InstanceMessage::NewNote).expect("encode"));
        bytes.extend(b"not json\n\n{\"unknown_future_message\":1}\n");
        bytes.extend(encode_frame(&InstanceMessage::Activate).expect("encode"));
        bytes.extend(br#""new_no"#);
        assert_eq!(
            decode_frames(&bytes),
            [InstanceMessage::NewNote, InstanceMessage::Activate]
        );
        assert!(decode_frames(b"").is_empty());
        assert!(
            decode_frames(br#""activate""#).is_empty(),
            "unterminated frame"
        );
    }

    #[test]
    fn oversized_messages_are_rejected_before_sending() {
        let huge = InstanceMessage::OpenFile(PathBuf::from("x".repeat(MAX_FRAME_BYTES)));
        assert!(matches!(
            encode_frame(&huge),
            Err(PlatformError::InvalidArgument { .. })
        ));
    }

    #[test]
    fn non_electing_notify_validates_its_arguments() {
        assert!(matches!(
            notify_running_primary_with_key(
                "a/b",
                &InstanceMessage::Reload,
                DEFAULT_NOTIFY_TIMEOUT
            ),
            Err(PlatformError::InvalidArgument { .. })
        ));
        let huge = InstanceMessage::FocusNote("x".repeat(MAX_FRAME_BYTES));
        assert!(matches!(
            notify_running_primary_with_key("floret-test", &huge, DEFAULT_NOTIFY_TIMEOUT),
            Err(PlatformError::InvalidArgument { .. })
        ));
    }

    #[test]
    fn dispatch_tolerates_a_dropped_receiver() {
        let (sender, receiver) = mpsc::channel();
        drop(receiver);
        dispatch(
            &encode_frame(&InstanceMessage::Activate).expect("encode"),
            &sender,
        );
    }
}
