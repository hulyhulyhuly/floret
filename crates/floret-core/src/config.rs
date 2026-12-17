//! User configuration persisted as JSON.

use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{CoreError, Result};
use crate::i18n::{Locale, TextKey};
use crate::model::{NoteColor, ViewMode};
use crate::storage::AppDirs;

/// Bump when a change needs an explicit migration step on load.
pub const CONFIG_SCHEMA_VERSION: u32 = 1;

/// Editor font size in points.
pub const FONT_SIZE_RANGE: RangeInclusive<u16> = 10..=32;
/// Spaces inserted for one level of indentation.
pub const TAB_INDENT_SIZE_RANGE: RangeInclusive<u8> = 2..=8;
/// Idle time after the last keystroke before an automatic save.
pub const AUTO_SAVE_DELAY_MS_RANGE: RangeInclusive<u64> = 150..=5000;
/// Desktop tile window opacity; below 0.4 tiles become hard to read.
pub const TILE_OPACITY_RANGE: RangeInclusive<f32> = 0.4..=1.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreference {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemePreference {
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];
}

impl From<ThemePreference> for TextKey {
    fn from(theme: ThemePreference) -> Self {
        match theme {
            ThemePreference::System => Self::ThemeSystem,
            ThemePreference::Light => Self::ThemeLight,
            ThemePreference::Dark => Self::ThemeDark,
        }
    }
}

/// Global shortcuts as accelerator strings (e.g. `CmdOrCtrl+Shift+N`).
/// Kept as plain strings so this crate stays free of OS-integration types;
/// `floret-platform` parses and validates them. `None` disables a shortcut.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HotkeyConfig {
    pub new_note: Option<String>,
    pub toggle_notes: Option<String>,
    /// Shows or hides the main window. Off by default: it is the shortcut
    /// most likely to collide with other apps, and the tray covers it.
    pub toggle_main: Option<String>,
}

impl Default for HotkeyConfig {
    fn default() -> Self {
        Self {
            new_note: Some("CmdOrCtrl+Alt+N".to_owned()),
            toggle_notes: Some("CmdOrCtrl+Alt+H".to_owned()),
            toggle_main: None,
        }
    }
}

impl HotkeyConfig {
    /// Trims accelerators and turns blank ones into `None` (disabled).
    pub fn sanitized(&self) -> Self {
        fn clean(accelerator: Option<&String>) -> Option<String> {
            accelerator
                .map(|a| a.trim())
                .filter(|a| !a.is_empty())
                .map(str::to_owned)
        }
        Self {
            new_note: clean(self.new_note.as_ref()),
            toggle_notes: clean(self.toggle_notes.as_ref()),
            toggle_main: clean(self.toggle_main.as_ref()),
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
    /// Closing the main window hides it to the tray instead of quitting.
    pub close_to_tray: bool,
    pub default_view_mode: ViewMode,
    /// See [`FONT_SIZE_RANGE`].
    pub font_size: u16,
    /// See [`TAB_INDENT_SIZE_RANGE`].
    pub tab_indent_size: u8,
    pub auto_save: bool,
    /// See [`AUTO_SAVE_DELAY_MS_RANGE`].
    pub auto_save_delay_ms: u64,
    /// Tiles show rendered Markdown instead of the raw source.
    pub tile_render_markdown: bool,
    /// Double-clicking a tile edits the note in place.
    pub tile_double_click_to_edit: bool,
    /// See [`TILE_OPACITY_RANGE`].
    pub tile_opacity: f32,
    /// Raw HTML embedded in notes is rendered rather than shown as text.
    pub render_raw_html: bool,
    /// Custom data directory; `None` uses the platform default. Must be
    /// absolute, see [`AppConfig::sanitized`].
    pub data_dir_override: Option<PathBuf>,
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
            close_to_tray: true,
            default_view_mode: ViewMode::Split,
            font_size: 14,
            tab_indent_size: 2,
            auto_save: true,
            auto_save_delay_ms: 500,
            tile_render_markdown: true,
            tile_double_click_to_edit: true,
            tile_opacity: 0.96,
            render_raw_html: true,
            data_dir_override: None,
        }
    }
}

impl AppConfig {
    /// Loads the config, returning defaults when the file does not exist yet.
    /// A malformed file is an error rather than silently reset, so user
    /// settings are never discarded without the caller deciding to.
    ///
    /// The result is [`sanitized`](Self::sanitized): hand-edited values out of
    /// range are clamped instead of reaching the UI.
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice::<Self>(&bytes)
                .map(|config| config.sanitized())
                .map_err(|e| CoreError::json(path, e)),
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

    /// A copy with every value forced into its supported range:
    /// - numeric settings are clamped to their `*_RANGE` constants;
    /// - a non-finite tile opacity falls back to the default;
    /// - blank hotkeys become `None` (disabled);
    /// - an empty or relative `data_dir_override` is dropped, because a
    ///   relative data directory would silently depend on the working
    ///   directory the app happened to be launched from.
    pub fn sanitized(&self) -> Self {
        let defaults = Self::default();
        let tile_opacity = if self.tile_opacity.is_finite() {
            self.tile_opacity
                .clamp(*TILE_OPACITY_RANGE.start(), *TILE_OPACITY_RANGE.end())
        } else {
            defaults.tile_opacity
        };
        let data_dir_override = self
            .data_dir_override
            .clone()
            .filter(|dir| !dir.as_os_str().is_empty() && dir.is_absolute());

        Self {
            hotkeys: self.hotkeys.sanitized(),
            font_size: clamp_to(self.font_size, &FONT_SIZE_RANGE),
            tab_indent_size: clamp_to(self.tab_indent_size, &TAB_INDENT_SIZE_RANGE),
            auto_save_delay_ms: clamp_to(self.auto_save_delay_ms, &AUTO_SAVE_DELAY_MS_RANGE),
            tile_opacity,
            data_dir_override,
            ..self.clone()
        }
    }

    /// Directory holding notes, metadata and images: the (valid) override if
    /// set, else the platform default from `dirs`.
    pub fn effective_data_dir(&self, dirs: &AppDirs) -> PathBuf {
        self.sanitized()
            .data_dir_override
            .unwrap_or_else(|| dirs.data_dir.clone())
    }
}

fn clamp_to<T: Ord + Copy>(value: T, range: &RangeInclusive<T>) -> T {
    value.clamp(*range.start(), *range.end())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn absolute_dir() -> PathBuf {
        std::env::temp_dir().join("floret-custom-data")
    }

    #[test]
    fn missing_file_yields_defaults() {
        let dir = tempfile::tempdir().expect("tempdir");
        let config = AppConfig::load(&dir.path().join("absent.json")).expect("load");
        assert_eq!(config, AppConfig::default());
    }

    #[test]
    fn defaults_match_the_documented_values() {
        let config = AppConfig::default();
        assert!(config.close_to_tray);
        assert_eq!(config.default_view_mode, ViewMode::Split);
        assert_eq!(config.font_size, 14);
        assert_eq!(config.tab_indent_size, 2);
        assert!(config.auto_save);
        assert_eq!(config.auto_save_delay_ms, 500);
        assert!(config.tile_render_markdown);
        assert!(config.tile_double_click_to_edit);
        assert!((config.tile_opacity - 0.96).abs() < f32::EPSILON);
        assert!(config.render_raw_html);
        assert_eq!(config.data_dir_override, None);
        assert_eq!(config.sanitized(), config, "defaults are already sane");
    }

    #[test]
    fn save_then_load_round_trips() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.json");
        let config = AppConfig {
            locale: Some(Locale::TraditionalChinese),
            theme: ThemePreference::Dark,
            close_to_tray: false,
            default_view_mode: ViewMode::Preview,
            font_size: 18,
            tab_indent_size: 4,
            auto_save: false,
            auto_save_delay_ms: 1200,
            tile_render_markdown: false,
            tile_double_click_to_edit: false,
            tile_opacity: 0.75,
            render_raw_html: false,
            data_dir_override: Some(absolute_dir()),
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
        assert!(config.close_to_tray);
        assert_eq!(config.font_size, 14);
    }

    #[test]
    fn legacy_file_without_new_fields_loads() {
        let legacy = r#"{
            "schema_version": 1,
            "locale": "zh-CN",
            "theme": "dark",
            "launch_at_login": true,
            "default_note_color": "blue",
            "hotkeys": { "new_note": null }
        }"#;
        let config: AppConfig = serde_json::from_str(legacy).expect("parse");
        assert_eq!(config.locale, Some(Locale::SimplifiedChinese));
        assert_eq!(config.default_note_color, NoteColor::Blue);
        assert_eq!(config.hotkeys.new_note, None);
        assert_eq!(
            config.hotkeys.toggle_notes,
            HotkeyConfig::default().toggle_notes
        );
        assert_eq!(config.default_view_mode, ViewMode::Split);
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

    #[test]
    fn sanitized_clamps_numeric_ranges() {
        let low = AppConfig {
            font_size: 1,
            tab_indent_size: 0,
            auto_save_delay_ms: 0,
            tile_opacity: 0.0,
            ..AppConfig::default()
        }
        .sanitized();
        assert_eq!(low.font_size, 10);
        assert_eq!(low.tab_indent_size, 2);
        assert_eq!(low.auto_save_delay_ms, 150);
        assert!((low.tile_opacity - 0.4).abs() < f32::EPSILON);

        let high = AppConfig {
            font_size: u16::MAX,
            tab_indent_size: u8::MAX,
            auto_save_delay_ms: u64::MAX,
            tile_opacity: 7.0,
            ..AppConfig::default()
        }
        .sanitized();
        assert_eq!(high.font_size, 32);
        assert_eq!(high.tab_indent_size, 8);
        assert_eq!(high.auto_save_delay_ms, 5000);
        assert!((high.tile_opacity - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn sanitized_replaces_non_finite_opacity() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let config = AppConfig {
                tile_opacity: bad,
                ..AppConfig::default()
            };
            assert!((config.sanitized().tile_opacity - 0.96).abs() < f32::EPSILON);
        }
    }

    #[test]
    fn sanitized_normalizes_hotkeys() {
        let config = AppConfig {
            hotkeys: HotkeyConfig {
                new_note: Some("  Ctrl+N  ".into()),
                toggle_notes: Some("   ".into()),
                toggle_main: Some(" Alt+M".into()),
            },
            ..AppConfig::default()
        }
        .sanitized();
        assert_eq!(config.hotkeys.new_note.as_deref(), Some("Ctrl+N"));
        assert_eq!(config.hotkeys.toggle_notes, None);
        assert_eq!(config.hotkeys.toggle_main.as_deref(), Some("Alt+M"));
    }

    #[test]
    fn toggle_main_shortcut_is_optional_on_disk() {
        // Files written before the shortcut existed keep loading, and the
        // new shortcut starts disabled.
        let config: AppConfig =
            serde_json::from_str(r#"{"hotkeys": {"new_note": "Alt+N", "toggle_notes": null}}"#)
                .expect("parse");
        assert_eq!(config.hotkeys.new_note.as_deref(), Some("Alt+N"));
        assert_eq!(config.hotkeys.toggle_main, None);
        assert_eq!(HotkeyConfig::default().toggle_main, None);
    }

    #[test]
    fn load_clamps_hand_edited_values() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.json");
        std::fs::write(&path, r#"{"font_size": 200, "auto_save_delay_ms": 1}"#).expect("write");
        let config = AppConfig::load(&path).expect("load");
        assert_eq!(config.font_size, 32);
        assert_eq!(config.auto_save_delay_ms, 150);
    }

    #[test]
    fn effective_data_dir_prefers_valid_override() {
        let dirs = AppDirs::rooted_at(std::env::temp_dir().join("floret-dirs"));
        let mut config = AppConfig::default();
        assert_eq!(config.effective_data_dir(&dirs), dirs.data_dir);

        config.data_dir_override = Some(absolute_dir());
        assert_eq!(config.effective_data_dir(&dirs), absolute_dir());

        config.data_dir_override = Some(PathBuf::from("relative/notes"));
        assert_eq!(config.effective_data_dir(&dirs), dirs.data_dir);
        assert_eq!(config.sanitized().data_dir_override, None);

        config.data_dir_override = Some(PathBuf::new());
        assert_eq!(config.effective_data_dir(&dirs), dirs.data_dir);
    }

    #[test]
    fn theme_maps_to_text_keys() {
        for theme in ThemePreference::ALL {
            let label = Locale::English.tr(theme.into());
            assert!(!label.is_empty());
        }
        assert_eq!(TextKey::from(ThemePreference::Dark), TextKey::ThemeDark);
    }
}
