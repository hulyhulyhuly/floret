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
/// How far one keyboard step moves the tile opacity.
pub const TILE_OPACITY_STEP: f32 = 0.1;
/// Interface zoom factor (75 %–200 %), applied on top of the OS display
/// scaling for high-density screens where the default UI is too small.
pub const UI_SCALE_RANGE: RangeInclusive<f32> = 0.75..=2.0;
/// How much one zoom-in or zoom-out shortcut changes [`AppConfig::ui_scale`].
pub const UI_SCALE_STEP: f32 = 0.10;
/// The UI scale that reproduces the original, unscaled layout.
pub const DEFAULT_UI_SCALE: f32 = 1.0;

/// `opacity` moved by `steps` [`TILE_OPACITY_STEP`]s (negative to lower it),
/// rounded to a whole percent so repeated steps do not accumulate float
/// error, and kept within [`TILE_OPACITY_RANGE`]. A non-finite input starts
/// from fully opaque.
pub fn step_tile_opacity(opacity: f32, steps: i32) -> f32 {
    let current = if opacity.is_finite() {
        opacity
    } else {
        *TILE_OPACITY_RANGE.end()
    };
    let next = current + steps as f32 * TILE_OPACITY_STEP;
    ((next * 100.).round() / 100.).clamp(*TILE_OPACITY_RANGE.start(), *TILE_OPACITY_RANGE.end())
}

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
    /// Zoom factor for the whole interface, note text included. See
    /// [`UI_SCALE_RANGE`] and [`sanitize_ui_scale`].
    pub ui_scale: f32,
    /// Font family of the interface and of rendered Markdown prose; `None`
    /// uses the operating system's UI font.
    pub ui_font_family: Option<String>,
    /// Font family of the note editor and of Markdown code; `None` uses the
    /// operating system's default monospace font.
    pub editor_font_family: Option<String>,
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
            ui_scale: DEFAULT_UI_SCALE,
            ui_font_family: None,
            editor_font_family: None,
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
    /// - the UI scale is cleaned up by [`sanitize_ui_scale`];
    /// - blank hotkeys and font families become `None` (disabled / system
    ///   default), and the others are trimmed;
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
            ui_scale: sanitize_ui_scale(self.ui_scale),
            ui_font_family: sanitize_font_family(self.ui_font_family.as_deref()),
            editor_font_family: sanitize_font_family(self.editor_font_family.as_deref()),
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

/// A UI scale the interface can use: a non-finite value becomes
/// [`DEFAULT_UI_SCALE`], anything else is clamped to [`UI_SCALE_RANGE`] and
/// rounded to whole percent, so repeated zoom steps (`0.1` has no exact
/// binary form) never drift to values such as `1.2000000476837158` on disk.
pub fn sanitize_ui_scale(scale: f32) -> f32 {
    if !scale.is_finite() {
        return DEFAULT_UI_SCALE;
    }
    let clamped = scale.clamp(*UI_SCALE_RANGE.start(), *UI_SCALE_RANGE.end());
    (clamped * 100.).round() / 100.
}

/// `scale` in whole percent, as shown to the user (`1.25` → `125`).
pub fn ui_scale_percent(scale: f32) -> u16 {
    // The sanitized range is 75..=200, so the cast cannot truncate.
    (sanitize_ui_scale(scale) * 100.).round() as u16
}

/// A keyboard zoom command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZoomStep {
    In,
    Out,
    Reset,
}

impl ZoomStep {
    /// The UI scale after applying this step to `current`: one
    /// [`UI_SCALE_STEP`] up or down (stopping at the ends of
    /// [`UI_SCALE_RANGE`]), or back to [`DEFAULT_UI_SCALE`].
    pub fn apply(self, current: f32) -> f32 {
        let current = sanitize_ui_scale(current);
        match self {
            Self::In => sanitize_ui_scale(current + UI_SCALE_STEP),
            Self::Out => sanitize_ui_scale(current - UI_SCALE_STEP),
            Self::Reset => DEFAULT_UI_SCALE,
        }
    }
}

/// A font family name as stored: trimmed, with a blank name meaning the
/// system default (`None`).
pub fn sanitize_font_family(family: Option<&str>) -> Option<String> {
    family
        .map(str::trim)
        .filter(|family| !family.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn absolute_dir() -> PathBuf {
        std::env::temp_dir().join("floret-custom-data")
    }

    #[test]
    fn opacity_steps_round_and_clamp() {
        let close = |a: f32, b: f32| (a - b).abs() < 1e-6;
        // The default 0.96 reaches full opacity in one step up.
        assert!(close(step_tile_opacity(0.96, 1), 1.0));
        assert!(close(step_tile_opacity(0.96, -1), 0.86));
        assert!(close(step_tile_opacity(1.0, 1), 1.0));
        assert!(close(step_tile_opacity(0.45, -1), 0.4));
        assert!(close(step_tile_opacity(0.4, -3), 0.4));
        // Ten steps down and back up land on whole percents, not 0.99999.
        let mut opacity = 1.0;
        for _ in 0..6 {
            opacity = step_tile_opacity(opacity, -1);
        }
        assert!(close(opacity, 0.4));
        for _ in 0..6 {
            opacity = step_tile_opacity(opacity, 1);
        }
        assert!(close(opacity, 1.0));
        assert!(close(step_tile_opacity(0.7, 1), 0.8));
        assert!(close(step_tile_opacity(f32::NAN, -1), 0.9));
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
        assert!((config.ui_scale - 1.0).abs() < f32::EPSILON);
        assert_eq!(config.ui_font_family, None);
        assert_eq!(config.editor_font_family, None);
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
            ui_scale: 1.35,
            ui_font_family: Some("Noto Sans TC".into()),
            editor_font_family: Some("JetBrains Mono".into()),
            ..AppConfig::default()
        };

        config.save(&path).expect("save");
        assert_eq!(AppConfig::load(&path).expect("load"), config);
    }

    #[test]
    fn ui_scale_is_written_without_float_noise() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.json");
        let mut scale = DEFAULT_UI_SCALE;
        for _ in 0..3 {
            scale = ZoomStep::In.apply(scale);
        }
        let config = AppConfig {
            ui_scale: scale,
            ..AppConfig::default()
        };
        config.save(&path).expect("save");
        let json = std::fs::read_to_string(&path).expect("read");
        assert!(json.contains(r#""ui_scale": 1.3"#), "{json}");
        assert_eq!(AppConfig::load(&path).expect("load").ui_scale, scale);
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
        // Appearance settings added later start at their defaults.
        assert!((config.ui_scale - DEFAULT_UI_SCALE).abs() < f32::EPSILON);
        assert_eq!(config.ui_font_family, None);
        assert_eq!(config.editor_font_family, None);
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
        std::fs::write(
            &path,
            r#"{"font_size": 200, "auto_save_delay_ms": 1, "ui_scale": 9.5,
                "ui_font_family": "  Inter  ", "editor_font_family": "   "}"#,
        )
        .expect("write");
        let config = AppConfig::load(&path).expect("load");
        assert_eq!(config.font_size, 32);
        assert_eq!(config.auto_save_delay_ms, 150);
        assert!((config.ui_scale - 2.0).abs() < f32::EPSILON);
        assert_eq!(config.ui_font_family.as_deref(), Some("Inter"));
        assert_eq!(config.editor_font_family, None);
    }

    #[test]
    fn ui_scale_is_clamped_rounded_and_never_non_finite() {
        let cases = [
            (1.0, 1.0),
            (0.1, 0.75),
            (-3.0, 0.75),
            (2.5, 2.0),
            (1.234, 1.23),
            (1.235_1, 1.24),
            (1.299_9, 1.3),
            (f32::NAN, 1.0),
            (f32::INFINITY, 1.0),
            (f32::NEG_INFINITY, 1.0),
        ];
        for (raw, expected) in cases {
            let sanitized = sanitize_ui_scale(raw);
            assert!(
                (sanitized - expected).abs() < 1e-6,
                "{raw} -> {sanitized}, expected {expected}"
            );
            assert!(UI_SCALE_RANGE.contains(&sanitized));
            assert_eq!(sanitize_ui_scale(sanitized), sanitized, "idempotent");
            let config = AppConfig {
                ui_scale: raw,
                ..AppConfig::default()
            };
            assert_eq!(config.sanitized().ui_scale, sanitized);
        }
    }

    #[test]
    fn zoom_steps_by_ten_percent_within_the_range() {
        assert_eq!(ui_scale_percent(ZoomStep::In.apply(1.0)), 110);
        assert_eq!(ui_scale_percent(ZoomStep::Out.apply(1.0)), 90);
        assert_eq!(ZoomStep::Reset.apply(1.7), DEFAULT_UI_SCALE);
        assert_eq!(ZoomStep::Reset.apply(f32::NAN), DEFAULT_UI_SCALE);

        // Stepping all the way up and down visits whole tens and stops at
        // the ends instead of overshooting.
        let mut scale = *UI_SCALE_RANGE.start();
        let mut seen = vec![ui_scale_percent(scale)];
        for _ in 0..20 {
            scale = ZoomStep::In.apply(scale);
            seen.push(ui_scale_percent(scale));
        }
        assert_eq!(*seen.last().expect("steps"), 200);
        assert!(seen.windows(2).all(|pair| pair[0] <= pair[1]));
        assert_eq!(&seen[..4], &[75, 85, 95, 105]);
        for _ in 0..20 {
            scale = ZoomStep::Out.apply(scale);
        }
        assert_eq!(ui_scale_percent(scale), 75);
        assert_eq!(ZoomStep::Out.apply(0.75), 0.75);
        assert_eq!(ZoomStep::In.apply(2.0), 2.0);
        // Ten steps from 100 % land exactly on 200 %, not 199 % or 201 %.
        let mut scale = DEFAULT_UI_SCALE;
        for _ in 0..10 {
            scale = ZoomStep::In.apply(scale);
        }
        assert_eq!(scale, 2.0);
    }

    #[test]
    fn ui_scale_percent_rounds_to_whole_percent() {
        assert_eq!(ui_scale_percent(1.0), 100);
        assert_eq!(ui_scale_percent(1.15), 115);
        assert_eq!(ui_scale_percent(0.75), 75);
        assert_eq!(ui_scale_percent(2.0), 200);
        assert_eq!(ui_scale_percent(f32::NAN), 100);
    }

    #[test]
    fn font_families_are_trimmed_and_blank_means_system_default() {
        assert_eq!(sanitize_font_family(None), None);
        assert_eq!(sanitize_font_family(Some("")), None);
        assert_eq!(sanitize_font_family(Some(" \t ")), None);
        assert_eq!(
            sanitize_font_family(Some("  Fira Code ")).as_deref(),
            Some("Fira Code")
        );
        let config = AppConfig {
            ui_font_family: Some("\tSegoe UI\n".into()),
            editor_font_family: Some(String::new()),
            ..AppConfig::default()
        }
        .sanitized();
        assert_eq!(config.ui_font_family.as_deref(), Some("Segoe UI"));
        assert_eq!(config.editor_font_family, None);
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
