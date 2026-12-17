//! Single-instance contract.
//!
//! The first process becomes the primary; later launches forward their intent
//! to it and exit, so e.g. a second `floret` from a launcher opens a new note
//! in the running instance instead of a second tray icon.

use crate::Result;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstanceRole {
    Primary,
    Secondary,
}

/// Intent forwarded from a secondary launch to the primary instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstanceMessage {
    /// Bring existing notes to the front.
    Activate,
    NewNote,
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
pub fn instance_key(app_id: &str, user: &str) -> String {
    let user: String = user
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    format!("{app_id}-{user}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instance_key_is_sanitized() {
        assert_eq!(instance_key("floret", r"CORP\huly x"), "floret-CORP_huly_x");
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
}
