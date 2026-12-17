//! Launch-at-login contract.
//!
//! Each OS has exactly one mechanism Floret uses; implementations land per
//! platform behind [`Autostart`] without changing callers.

use std::path::PathBuf;

use crate::Result;

/// What gets registered to run at login.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutostartEntry {
    /// Stable identifier (registry value name, plist label, desktop file name).
    pub app_id: String,
    pub display_name: String,
    pub executable: PathBuf,
    pub args: Vec<String>,
}

/// Native launch-at-login mechanism for the current OS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutostartMechanism {
    /// `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` value.
    WindowsRunKey,
    /// `~/Library/LaunchAgents/<label>.plist` (or `SMAppService` when bundled).
    MacLaunchAgent,
    /// `$XDG_CONFIG_HOME/autostart/<app_id>.desktop`.
    XdgAutostart,
}

impl AutostartMechanism {
    pub const fn current() -> Self {
        #[cfg(target_os = "windows")]
        {
            Self::WindowsRunKey
        }
        #[cfg(target_os = "macos")]
        {
            Self::MacLaunchAgent
        }
        #[cfg(target_os = "linux")]
        {
            Self::XdgAutostart
        }
    }
}

pub trait Autostart {
    fn is_enabled(&self, entry: &AutostartEntry) -> Result<bool>;
    /// Idempotent: enabling twice or disabling a missing entry succeeds.
    fn set_enabled(&self, entry: &AutostartEntry, enabled: bool) -> Result<()>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mechanism_matches_target() {
        let mechanism = AutostartMechanism::current();
        if cfg!(target_os = "windows") {
            assert_eq!(mechanism, AutostartMechanism::WindowsRunKey);
        } else if cfg!(target_os = "macos") {
            assert_eq!(mechanism, AutostartMechanism::MacLaunchAgent);
        } else {
            assert_eq!(mechanism, AutostartMechanism::XdgAutostart);
        }
    }
}
