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

pub mod autostart;
pub mod hotkey;
pub mod single_instance;
pub mod tray;
pub mod window_ext;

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

    #[error("invalid accelerator {accelerator:?}: {reason}")]
    InvalidAccelerator { accelerator: String, reason: String },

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
    fn unsupported_error_names_feature() {
        let message = PlatformError::unsupported("desktop layer").to_string();
        assert!(message.contains("desktop layer"));
    }
}
