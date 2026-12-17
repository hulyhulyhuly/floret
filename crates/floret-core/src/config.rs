//! User configuration persisted as JSON.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{CoreError, Result};
use crate::i18n::Locale;
use crate::model::NoteColor;

/// Bump when a change needs an explicit migration step on load.
pub const CONFIG_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreference {
    #[default]
    System,
    Light,
    Dark,
}

/// Global shortcuts as accelerator strings (e.g. `CmdOrCtrl+Shift+N`).
/// Kept as plain strings so this crate stays free of OS-integration types;
/// `floret-platform` parses and validates them. `None` disables a shortcut.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HotkeyConfig {
    pub new_note: Option<String>,
    pub toggle_notes: Option<String>,
}

impl Default for HotkeyConfig {
    fn default() -> Self {
        Self {
            new_note: Some("CmdOrCtrl+Alt+N".to_owned()),
            toggle_notes: Some("CmdOrCtrl+Alt+H".to_owned()),
        }
    }
}

/// `#[serde(default)]` makes every field optional on disk, so adding a field
/// never breaks older config files.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub schema_version: u32,
    /// `None` follows the OS locale.
    pub locale: Option<Locale>,
    pub theme: ThemePreference,
    pub launch_at_login: bool,
    pub default_note_color: NoteColor,
    pub hotkeys: HotkeyConfig,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            schema_version: CONFIG_SCHEMA_VERSION,
            locale: None,
            theme: ThemePreference::default(),
            launch_at_login: false,
            default_note_color: NoteColor::default(),
            hotkeys: HotkeyConfig::default(),
        }
    }
}

impl AppConfig {
    /// Loads the config, returning defaults when the file does not exist yet.
    /// A malformed file is an error rather than silently reset, so user
    /// settings are never discarded without the caller deciding to.
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| CoreError::json(path, e)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                tracing::info!(path = %path.display(), "no config file yet, using defaults");
                Ok(Self::default())
            }
            Err(e) => Err(CoreError::io(path, e)),
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let json = serde_json::to_vec_pretty(self).map_err(|e| CoreError::json(path, e))?;
        crate::storage::write_atomic(path, &json)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_yields_defaults() {
        let dir = tempfile::tempdir().expect("tempdir");
        let config = AppConfig::load(&dir.path().join("absent.json")).expect("load");
        assert_eq!(config, AppConfig::default());
    }

    #[test]
    fn save_then_load_round_trips() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.json");
        let config = AppConfig {
            locale: Some(Locale::TraditionalChinese),
            theme: ThemePreference::Dark,
            ..AppConfig::default()
        };

        config.save(&path).expect("save");
        assert_eq!(AppConfig::load(&path).expect("load"), config);
    }

    #[test]
    fn partial_file_fills_defaults() {
        let config: AppConfig = serde_json::from_str(r#"{"theme":"light"}"#).expect("parse");
        assert_eq!(config.theme, ThemePreference::Light);
        assert_eq!(config.hotkeys, HotkeyConfig::default());
    }

    #[test]
    fn malformed_file_is_an_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.json");
        std::fs::write(&path, "{ not json").expect("write");
        assert!(matches!(
            AppConfig::load(&path),
            Err(CoreError::Json { .. })
        ));
    }
}
