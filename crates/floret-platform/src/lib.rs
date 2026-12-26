//! Floret OS integration layer.
//!
//! Every OS-specific behavior lives behind a small contract in this crate so
//! the app crate never needs `#[cfg(target_os)]`. Modules gate their
//! implementations per platform; the public types are identical everywhere.
//!
//! Threading rule shared by [`tray`] and [`hotkey`]: OS handles must be
//! created on the main thread *after* the GPUI event loop is running (i.e.
//! inside `Application::run`). macOS enforces this; Windows requires the
//! creating thread to pump messages, which GPUI's main thread does.

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
compile_error!("floret-platform supports only Windows, macOS and Linux");

pub mod ai_clients;
pub mod app_icon;
pub mod autostart;
pub mod command_line;
pub mod console;
pub mod environment;
pub mod hotkey;
pub mod locale;
pub mod placement;
pub mod reopen;
pub mod single_instance;
pub mod tray;
pub mod watcher;
pub mod window_ext;

#[cfg(target_os = "windows")]
mod registry;
#[cfg(target_os = "windows")]
mod win32;

/// Floret's freedesktop desktop id. Linux docks match a window to its
/// `<id>.desktop` entry by the window's `app_id`, and load the icon installed
/// under the same name. Distinct from the data-folder / IPC identifier.
pub const DESKTOP_ID: &str = "dev.floret.Floret";

/// Desktop operating systems Floret supports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Os {
    Windows,
    MacOs,
    Linux,
}

impl Os {
    pub const fn current() -> Self {
        #[cfg(target_os = "windows")]
        {
            Self::Windows
        }
        #[cfg(target_os = "macos")]
        {
            Self::MacOs
        }
        #[cfg(target_os = "linux")]
        {
            Self::Linux
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PlatformError {
    #[error("{feature} is not supported on {os:?}")]
    Unsupported { feature: &'static str, os: Os },

    #[error("invalid {what} {value:?}: {reason}")]
    InvalidArgument {
        what: &'static str,
        value: String,
        reason: &'static str,
    },

    #[error("the {0} directory could not be determined")]
    DirectoryUnavailable(&'static str),

    #[error("invalid accelerator {accelerator:?}: {reason}")]
    InvalidAccelerator { accelerator: String, reason: String },

    #[error("accelerator {accelerator:?} is already bound to {action:?}")]
    HotkeyInUse {
        accelerator: String,
        action: hotkey::HotkeyAction,
    },

    #[error("global hotkey error: {0}")]
    Hotkey(#[from] global_hotkey::Error),

    #[error("tray icon error: {0}")]
    Tray(#[from] tray_icon::Error),

    #[error("tray menu error: {0}")]
    Menu(#[from] tray_icon::menu::Error),

    #[error("invalid icon: {0}")]
    Icon(#[from] tray_icon::BadIcon),

    #[error("failed to decode image: {0}")]
    Image(#[from] image::ImageError),

    #[error("only a secondary instance can notify the primary")]
    NotSecondary,

    #[error("invalid instance message: {0}")]
    InstanceMessage(#[from] serde_json::Error),

    #[error("window handle unavailable: {0}")]
    WindowHandle(#[from] raw_window_handle::HandleError),

    #[error("invalid window handle: {0}")]
    InvalidWindowHandle(&'static str),

    #[error("{0} is only possible on the main thread")]
    NotMainThread(&'static str),

    #[error("filesystem watcher error: {0}")]
    Watcher(#[from] notify::Error),

    #[error("{} already exists and does not belong to Floret", path.display())]
    Occupied { path: std::path::PathBuf },

    #[error(
        "{client} already has a server named \"floret\" that was set up differently: {command}; \
         to replace it, remove it first with: {removal}"
    )]
    ForeignRegistration {
        client: &'static str,
        /// What the entry runs.
        command: String,
        /// The command line that removes it.
        removal: String,
    },

    #[error("`{command}` failed: {output}")]
    CommandFailed {
        command: String,
        /// What it printed, or its exit code if it said nothing.
        output: String,
    },

    #[error("`{command}` did not finish within {seconds} seconds")]
    CommandTimedOut { command: String, seconds: u64 },

    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl PlatformError {
    pub const fn unsupported(feature: &'static str) -> Self {
        Self::Unsupported {
            feature,
            os: Os::current(),
        }
    }
}

pub type Result<T, E = PlatformError> = std::result::Result<T, E>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smoke_current_os_matches_target() {
        let expected = if cfg!(target_os = "windows") {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            Os::MacOs
        } else {
            Os::Linux
        };
        assert_eq!(Os::current(), expected);
    }

    #[test]
    fn shipped_desktop_entry_matches_the_desktop_id() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/linux")
            .join(format!("{DESKTOP_ID}.desktop"));
        let entry = std::fs::read_to_string(&path).expect("the entry is named after the id");
        let value = |key: &str| {
            entry
                .lines()
                .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
        };
        assert_eq!(value("StartupWMClass"), Some(DESKTOP_ID));
        assert_eq!(value("Icon"), Some(DESKTOP_ID));
        // The command line takes a single file.
        assert_eq!(value("Exec"), Some("floret %f"));
    }

    #[test]
    fn unsupported_error_names_feature() {
        let message = PlatformError::unsupported("desktop layer").to_string();
        assert!(message.contains("desktop layer"));
    }

    #[test]
    fn invalid_argument_error_names_value_and_reason() {
        let message = PlatformError::InvalidArgument {
            what: "app id",
            value: "a/b".to_owned(),
            reason: "must not contain path separators",
        }
        .to_string();
        assert!(message.contains("app id"));
        assert!(message.contains("\"a/b\""));
        assert!(message.contains("path separators"));
    }
}
