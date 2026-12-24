//! End-to-end single-instance tests over the real OS transport (named mutex +
//! named pipe on Windows, `flock` + Unix domain socket elsewhere).
//!
//! Every test uses its own random key, so tests run in parallel and never
//! interfere with a Floret instance the developer has running.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use floret_platform::PlatformError;
use floret_platform::single_instance::{
    InstanceGuard, InstanceMessage, InstanceRole, NativeInstanceGuard,
    notify_running_primary_with_key, quit_running_primary_with_key,
};

const RECEIVE_TIMEOUT: Duration = Duration::from_secs(10);

fn unique_key() -> String {
    // Keep short enough to stay well within macOS's 103-byte Unix socket path
    // limit even under `/var/folders/.../T/`.
    let hex = uuid::Uuid::now_v7().simple().to_string();
    format!("ft-{}", &hex[16..])
}

fn acquire_primary(key: &str) -> (NativeInstanceGuard, Receiver<InstanceMessage>) {
    let (guard, receiver) = NativeInstanceGuard::acquire_with_key(key).expect("acquire primary");
    assert_eq!(guard.role(), InstanceRole::Primary);
    (guard, receiver.expect("primary gets a receiver"))
}

fn acquire_secondary(key: &str) -> NativeInstanceGuard {
    let (guard, receiver) = NativeInstanceGuard::acquire_with_key(key).expect("acquire secondary");
    assert_eq!(guard.role(), InstanceRole::Secondary);
    assert!(receiver.is_none(), "secondary must not get a receiver");
    guard
}

#[test]
fn primary_receives_every_message_kind_from_a_secondary() {
    let key = unique_key();
    let (primary, receiver) = acquire_primary(&key);
    let secondary = acquire_secondary(&key);

    let messages = [
        InstanceMessage::Activate,
        InstanceMessage::NewNote,
        InstanceMessage::OpenFile(PathBuf::from("test.md")),
    ];
    for message in &messages {
        secondary.notify_primary(message).expect("notify primary");
        assert_eq!(
            receiver.recv_timeout(RECEIVE_TIMEOUT).expect("delivered"),
            *message
        );
    }

    drop(secondary);
    drop(primary);
    // The listener thread owned the sender; it is gone once the guard dropped.
    assert_eq!(
        receiver.recv_timeout(RECEIVE_TIMEOUT),
        Err(RecvTimeoutError::Disconnected)
    );
}

#[test]
fn only_a_secondary_may_notify() {
    let key = unique_key();
    let (primary, _receiver) = acquire_primary(&key);
    assert!(matches!(
        primary.notify_primary(&InstanceMessage::Activate),
        Err(PlatformError::NotSecondary)
    ));
}

#[test]
fn dropping_the_primary_releases_the_instance() {
    let key = unique_key();
    let (primary, _receiver) = acquire_primary(&key);
    let stale_secondary = acquire_secondary(&key);
    drop(primary);

    // A secondary elected under the old primary fails fast instead of hanging.
    let started = Instant::now();
    let result = stale_secondary
        .notify_primary_with_timeout(&InstanceMessage::Activate, Duration::from_millis(300));
    assert!(result.is_err(), "nobody is listening any more");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "notify must respect its timeout, took {:?}",
        started.elapsed()
    );

    // The next launch becomes primary and is reachable again.
    let (_primary, receiver) = acquire_primary(&key);
    let secondary = acquire_secondary(&key);
    secondary
        .notify_primary(&InstanceMessage::NewNote)
        .expect("notify new primary");
    assert_eq!(
        receiver.recv_timeout(RECEIVE_TIMEOUT).expect("delivered"),
        InstanceMessage::NewNote
    );
}

#[test]
fn a_primary_is_asked_to_quit_and_waited_for() {
    let key = unique_key();
    let timeout = Duration::from_secs(10);
    let quit = || quit_running_primary_with_key(&key, timeout).expect("asked");
    assert!(quit(), "nobody runs");

    let (primary, receiver) = acquire_primary(&key);
    let app = thread::spawn(move || {
        let message = receiver.recv_timeout(RECEIVE_TIMEOUT).expect("delivered");
        // Saving takes a while.
        thread::sleep(Duration::from_millis(300));
        drop(primary);
        message
    });
    let started = Instant::now();
    assert!(quit());
    assert!(started.elapsed() >= Duration::from_millis(300), "waited");
    assert_eq!(app.join().expect("app"), InstanceMessage::Quit);

    // Asking leaves nothing behind that would keep the next one from starting.
    acquire_primary(&key);
}

#[test]
fn a_primary_that_stays_is_reported_after_the_timeout() {
    let key = unique_key();
    let (_primary, _receiver) = acquire_primary(&key);
    let timeout = Duration::from_millis(200);
    assert!(!quit_running_primary_with_key(&key, timeout).expect("asked"));

    let (guard, receiver) =
        NativeInstanceGuard::acquire_with_key_within(&key, timeout).expect("acquire");
    assert_eq!(guard.role(), InstanceRole::Secondary);
    assert!(receiver.is_none());
}

#[test]
fn a_successor_takes_over_as_soon_as_the_primary_is_gone() {
    let key = unique_key();
    let (primary, _receiver) = acquire_primary(&key);
    let app = thread::spawn(move || {
        thread::sleep(Duration::from_millis(200));
        drop(primary);
    });
    let (guard, receiver) =
        NativeInstanceGuard::acquire_with_key_within(&key, Duration::from_secs(10))
            .expect("acquire");
    assert_eq!(guard.role(), InstanceRole::Primary);
    assert!(receiver.is_some());
    app.join().expect("app");
}

#[test]
fn repeated_acquire_and_release_cycles_stay_clean() {
    let key = unique_key();
    for _ in 0..5 {
        let (primary, receiver) = acquire_primary(&key);
        let secondary = acquire_secondary(&key);
        secondary
            .notify_primary(&InstanceMessage::Activate)
            .expect("notify");
        assert_eq!(
            receiver.recv_timeout(RECEIVE_TIMEOUT).expect("delivered"),
            InstanceMessage::Activate
        );
        drop(secondary);
        drop(primary);
    }
}

#[test]
fn concurrent_secondaries_are_all_delivered() {
    const SENDERS: usize = 4;
    const MESSAGES_PER_SENDER: usize = 5;

    let key = unique_key();
    let (_primary, receiver) = acquire_primary(&key);

    let senders: Vec<_> = (0..SENDERS)
        .map(|sender| {
            let key = key.clone();
            thread::spawn(move || {
                let secondary = acquire_secondary(&key);
                for index in 0..MESSAGES_PER_SENDER {
                    let path = PathBuf::from(format!("sender-{sender}/note-{index}.md"));
                    secondary
                        .notify_primary_with_timeout(
                            &InstanceMessage::OpenFile(path),
                            Duration::from_secs(10),
                        )
                        .expect("notify primary");
                }
            })
        })
        .collect();
    for sender in senders {
        sender.join().expect("sender thread");
    }

    let mut received: Vec<_> = (0..SENDERS * MESSAGES_PER_SENDER)
        .map(|_| receiver.recv_timeout(RECEIVE_TIMEOUT).expect("delivered"))
        .collect();
    received.sort_by_key(|message| format!("{message:?}"));
    let mut expected: Vec<_> = (0..SENDERS)
        .flat_map(|sender| {
            (0..MESSAGES_PER_SENDER).map(move |index| {
                InstanceMessage::OpenFile(PathBuf::from(format!("sender-{sender}/note-{index}.md")))
            })
        })
        .collect();
    expected.sort_by_key(|message| format!("{message:?}"));
    assert_eq!(received, expected);
}

#[test]
fn notifying_without_a_primary_returns_false_at_once() {
    let key = unique_key();

    let started = Instant::now();
    let delivered =
        notify_running_primary_with_key(&key, &InstanceMessage::Reload, RECEIVE_TIMEOUT)
            .expect("an absent primary is not an error");
    assert!(!delivered);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "an absent primary must not be waited for, took {:?}",
        started.elapsed()
    );

    // Notifying never takes part in the election: the key is still free.
    let (_primary, _receiver) = acquire_primary(&key);
}

#[test]
fn notifying_a_running_primary_delivers_every_message_kind() {
    let key = unique_key();
    let (primary, receiver) = acquire_primary(&key);

    let note = "0193a4b2-c3d4-7e5f-8a6b-1c2d3e4f5a6b".to_owned();
    let messages = [
        InstanceMessage::Activate,
        InstanceMessage::NewNote,
        InstanceMessage::OpenFile(PathBuf::from("test.md")),
        InstanceMessage::Reload,
        InstanceMessage::OpenTile(note.clone()),
        InstanceMessage::CloseTile(note.clone()),
        InstanceMessage::FocusNote(note),
    ];
    for message in &messages {
        let delivered = notify_running_primary_with_key(&key, message, RECEIVE_TIMEOUT)
            .expect("notify running primary");
        assert!(delivered, "{message:?} must reach the primary");
        assert_eq!(
            receiver.recv_timeout(RECEIVE_TIMEOUT).expect("delivered"),
            *message
        );
    }

    // The notifier never became primary or blocked the election.
    let _secondary = acquire_secondary(&key);

    drop(primary);
    let started = Instant::now();
    let delivered =
        notify_running_primary_with_key(&key, &InstanceMessage::Reload, RECEIVE_TIMEOUT)
            .expect("a departed primary is not an error");
    assert!(!delivered, "nobody is listening any more");
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn a_silent_client_cannot_block_the_primary_forever() {
    let key = unique_key();
    let (primary, receiver) = acquire_primary(&key);

    // A peer that connects and never writes; the primary hangs up on it after
    // its per-connection deadline and keeps serving.
    let _silent = open_silent_connection(&key);

    let secondary = acquire_secondary(&key);
    secondary
        .notify_primary_with_timeout(&InstanceMessage::Activate, Duration::from_secs(10))
        .expect("notify despite silent peer");
    assert_eq!(
        receiver.recv_timeout(RECEIVE_TIMEOUT).expect("delivered"),
        InstanceMessage::Activate
    );

    // Dropping must not hang on the silent peer either.
    let started = Instant::now();
    drop(primary);
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[cfg(unix)]
fn open_silent_connection(key: &str) -> std::os::unix::net::UnixStream {
    let socket = floret_platform::single_instance::unix_socket_path(key).expect("socket path");
    std::os::unix::net::UnixStream::connect(socket).expect("connect")
}

#[cfg(target_os = "windows")]
fn open_silent_connection(key: &str) -> std::fs::File {
    // Session-suffixed pipe name, as the guard builds it.
    let mut session = 0;
    // SAFETY: valid out-pointer.
    let ok = unsafe {
        windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId(
            std::process::id(),
            &mut session,
        )
    };
    assert_ne!(ok, 0);
    std::fs::OpenOptions::new()
        .write(true)
        .open(format!(r"\\.\pipe\{key}-{session}"))
        .expect("connect")
}
