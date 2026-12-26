//! User configuration persisted as JSON.

use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::{CoreError, Result};
use crate::i18n::{Locale, TextKey};
use crate::model::{NoteColor, Rgb, ViewMode};
use crate::storage::{AppDirs, json_keeping_unknown_fields, strip_bom, write_atomic};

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
/// How strongly the paper of notes shows their color: from half of what the
/// theme has in mind, which is almost white (or black) paper, to twice as much.
pub const PAPER_TINT_RANGE: RangeInclusive<f32> = 0.5..=2.0;
/// How many colors of their own users can keep. Two rows of six in the palette
/// hold them and the button that makes another one.
pub const MAX_OWN_COLORS: usize = 11;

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

/// The colors, corners and fonts of all windows, and the papers of notes. Every
/// theme has a light and a dark side; [`ThemePreference`] says which one shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorTheme {
    /// Neutral gray around floral stationery.
    #[default]
    Floret,
    /// Warm stone, and seven gems that each stand for something.
    KohakuGems,
}

impl ColorTheme {
    pub const ALL: [Self; 2] = [Self::Floret, Self::KohakuGems];

    /// What it is called, in every language.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Floret => "Floret",
            Self::KohakuGems => "Kohaku Gems",
        }
    }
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
    pub color_theme: ColorTheme,
    pub launch_at_login: bool,
    pub default_note_color: NoteColor,
    /// Colors the user made, the latest first; at most [`MAX_OWN_COLORS`].
    /// Notes hold their own copy, so forgetting one here changes none.
    pub own_colors: Vec<Rgb>,
    /// See [`PAPER_TINT_RANGE`].
    pub paper_tint: f32,
    pub hotkeys: HotkeyConfig,
    /// Closing the main window hides it to the tray instead of quitting.
    pub close_to_tray: bool,
    /// Asks once a day whether there is a new version. Nothing is downloaded
    /// unless the user says so.
    pub check_for_updates: bool,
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
    /// Tiles can be linked with each other (see [`crate::links`]). Off by default
    /// while it is an experiment; links that exist are kept either way.
    pub tile_links: bool,
    /// While [`Self::tile_links`] is on, the tiles linked with the one in front, or with
    /// the one that the pointer rests on, have a frame.
    pub tile_link_resonance: bool,
    /// A tile that is let go near another one or the edge of the screen lines up
    /// with it. Off by default while it is an experiment.
    pub tile_snapping: bool,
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
            color_theme: ColorTheme::default(),
            launch_at_login: false,
            default_note_color: NoteColor::default(),
            own_colors: Vec::new(),
            paper_tint: 1.0,
            hotkeys: HotkeyConfig::default(),
            close_to_tray: true,
            check_for_updates: true,
            default_view_mode: ViewMode::Split,
            font_size: 14,
            tab_indent_size: 2,
            auto_save: true,
            auto_save_delay_ms: 500,
            tile_render_markdown: true,
            tile_double_click_to_edit: true,
            tile_opacity: 0.96,
            tile_links: false,
            tile_link_resonance: true,
            tile_snapping: false,
            render_raw_html: true,
            data_dir_override: None,
            ui_scale: DEFAULT_UI_SCALE,
            ui_font_family: None,
            editor_font_family: None,
        }
    }
}

/// The field naming the data folder, as listed in [`LoadedConfig::ignored`].
pub const DATA_DIR_OVERRIDE: &str = "data_dir_override";

/// A loaded [`AppConfig`] and what could not be taken over from the file.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedConfig {
    pub config: AppConfig,
    /// Dotted names (`theme`, `hotkeys.new_note`) of the fields that fell back
    /// to their defaults. Saving `config` loses what the file said for them.
    pub ignored: Vec<String>,
}

impl AppConfig {
    /// Loads the config, returning defaults when the file does not exist yet.
    /// A file that is not a JSON object is an error rather than silently
    /// reset, so user settings are never discarded without the caller deciding
    /// to.
    ///
    /// Fields are read one by one: an unusable value (wrong type, or an enum
    /// value from a newer version) costs only that field, which falls back to
    /// its default with a warning. The exception is `data_dir_override`: a
    /// value that is not a string is an error, because using the default
    /// folder instead would make the user's notes appear to be gone.
    ///
    /// The result is [`sanitized`](Self::sanitized): hand-edited values out of
    /// range are clamped instead of reaching the UI.
    pub fn load(path: &Path) -> Result<Self> {
        Self::load_reporting(path).map(|loaded| loaded.config)
    }

    /// Like [`load`](Self::load), also naming the fields that were dropped, for
    /// callers that may overwrite the file.
    pub fn load_reporting(path: &Path) -> Result<LoadedConfig> {
        match std::fs::read(path) {
            Ok(bytes) => Self::parse(&bytes).map_err(|e| CoreError::json(path, e)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                tracing::info!(path = %path.display(), "no config file yet, using defaults");
                Ok(LoadedConfig {
                    config: Self::default(),
                    ignored: Vec::new(),
                })
            }
            Err(e) => Err(CoreError::io(path, e)),
        }
    }

    fn parse(bytes: &[u8]) -> serde_json::Result<LoadedConfig> {
        let mut input: Map<String, Value> = serde_json::from_slice(strip_bom(bytes))?;

        if input
            .get(DATA_DIR_OVERRIDE)
            .is_some_and(|dir| !dir.is_null() && !dir.is_string())
        {
            return Err(serde::de::Error::custom(
                "data_dir_override must be a string or null",
            ));
        }
        fit_integer_settings(&mut input);

        // Starting from the serialized defaults covers every field, present
        // and future, without listing them here.
        let mut merged = serde_json::to_value(Self::default())?;
        let mut ignored = Vec::new();
        overlay(&mut merged, &mut Vec::new(), input, &mut ignored);

        let config = serde_json::from_value::<Self>(merged)?;
        let sanitized = config.sanitized();
        if config.data_dir_override.is_some() && sanitized.data_dir_override.is_none() {
            // Dropped for being relative. The library then opens elsewhere,
            // which the user must hear about.
            ignored.push(DATA_DIR_OVERRIDE.to_owned());
        }
        Ok(LoadedConfig {
            config: sanitized,
            ignored,
        })
    }

    /// Settings in the file that only a newer version knows stay in it.
    pub fn save(&self, path: &Path) -> Result<()> {
        let existing = std::fs::read(path).ok();
        let json = json_keeping_unknown_fields(self, existing.as_deref())
            .map_err(|e| CoreError::json(path, e))?;
        write_atomic(path, &json)
    }

    /// A copy with every value forced into its supported range:
    /// - numeric settings are clamped to their `*_RANGE` constants;
    /// - a non-finite tile opacity or paper tint falls back to the default;
    /// - own colors are listed once each, and only [`MAX_OWN_COLORS`] of them;
    /// - the UI scale is cleaned up by [`sanitize_ui_scale`];
    /// - blank hotkeys and font families become `None` (disabled / system
    ///   default), and the others are trimmed;
    /// - an empty or relative `data_dir_override` is dropped, because a
    ///   relative data directory would silently depend on the working
    ///   directory the app happened to be launched from.
    pub fn sanitized(&self) -> Self {
        let defaults = Self::default();
        let fit = |value: f32, range: RangeInclusive<f32>, default: f32| {
            if value.is_finite() {
                value.clamp(*range.start(), *range.end())
            } else {
                default
            }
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
            tile_opacity: fit(self.tile_opacity, TILE_OPACITY_RANGE, defaults.tile_opacity),
            own_colors: distinct_own_colors(&self.own_colors),
            paper_tint: fit(self.paper_tint, PAPER_TINT_RANGE, defaults.paper_tint),
            data_dir_override,
            ui_scale: sanitize_ui_scale(self.ui_scale),
            ui_font_family: sanitize_font_family(self.ui_font_family.as_deref()),
            editor_font_family: sanitize_font_family(self.editor_font_family.as_deref()),
            ..self.clone()
        }
    }

    /// Puts a color that the user made first among [`Self::own_colors`]. One
    /// that is there already keeps its place, so that the palette stays as the
    /// user knows it.
    pub fn keep_own_color(&mut self, color: Rgb) {
        if !self.own_colors.contains(&color) {
            self.own_colors.insert(0, color);
            self.own_colors.truncate(MAX_OWN_COLORS);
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

fn distinct_own_colors(colors: &[Rgb]) -> Vec<Rgb> {
    let mut distinct = Vec::new();
    for color in colors {
        if distinct.len() < MAX_OWN_COLORS && !distinct.contains(color) {
            distinct.push(*color);
        }
    }
    distinct
}

fn clamp_to<T: Ord + Copy>(value: T, range: &RangeInclusive<T>) -> T {
    value.clamp(*range.start(), *range.end())
}

/// Rounds and clamps hand-edited numbers that the integer field types cannot
/// hold (negative, fractional, too large), so that they are treated like any
/// other out-of-range value instead of being reset.
fn fit_integer_settings(input: &mut Map<String, Value>) {
    fn widen<T: Copy + Into<u64>>(range: &RangeInclusive<T>) -> RangeInclusive<u64> {
        (*range.start()).into()..=(*range.end()).into()
    }
    for (key, range) in [
        ("font_size", widen(&FONT_SIZE_RANGE)),
        ("tab_indent_size", widen(&TAB_INDENT_SIZE_RANGE)),
        ("auto_save_delay_ms", AUTO_SAVE_DELAY_MS_RANGE),
    ] {
        if let Some(value) = input.get_mut(key)
            && let Some(number) = value.as_f64()
        {
            // The cast saturates, so nothing wraps around before the clamp.
            *value = clamp_to(number.round() as u64, &range).into();
        }
    }
}

/// Copies the values of `input` into the object at `path` inside `config`, one
/// key at a time, keeping each only if the result still deserializes. Objects
/// such as `hotkeys` are merged the same way, so one bad entry does not take
/// its neighbors with it. Unknown keys are skipped.
fn overlay(
    config: &mut Value,
    path: &mut Vec<String>,
    input: Map<String, Value>,
    ignored: &mut Vec<String>,
) {
    fn slot<'a>(config: &'a mut Value, path: &[String]) -> Option<&'a mut Value> {
        path.iter()
            .try_fold(config, |value, key| value.get_mut(key))
    }

    for (key, value) in input {
        path.push(key);
        let problem = match (slot(config, path).map(|s| s.is_object()), value) {
            (None, _) => None,
            (Some(true), Value::Object(inner)) => {
                overlay(config, path, inner, ignored);
                None
            }
            // Serde would also read a struct from an array, by position.
            (Some(true), _) => Some("expected an object".to_owned()),
            (Some(false), value) => {
                let previous = slot(config, path).map(|s| std::mem::replace(s, value));
                match AppConfig::deserialize(&*config) {
                    Ok(_) => None,
                    Err(error) => {
                        if let (Some(slot), Some(previous)) = (slot(config, path), previous) {
                            *slot = previous;
                        }
                        Some(error.to_string())
                    }
                }
            }
        };
        if let Some(error) = problem {
            let field = path.join(".");
            tracing::warn!(%field, %error, "invalid setting; using its default");
            ignored.push(field);
        }
        path.pop();
    }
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
        assert_eq!(config.own_colors, []);
        assert!((config.paper_tint - 1.0).abs() < f32::EPSILON);
        assert_eq!(config.sanitized(), config, "defaults are already sane");
    }

    #[test]
    fn own_colors_are_kept_once_and_the_latest_first() {
        let color = Rgb::from_u32;
        let mut config = AppConfig::default();
        config.keep_own_color(color(1));
        config.keep_own_color(color(2));
        assert_eq!(config.own_colors, [color(2), color(1)]);
        // Using one again moves nothing under the pointer.
        config.keep_own_color(color(1));
        assert_eq!(config.own_colors, [color(2), color(1)]);

        for value in 3..=20 {
            config.keep_own_color(color(value));
        }
        assert_eq!(config.own_colors.len(), MAX_OWN_COLORS);
        assert_eq!(config.own_colors[0], color(20));
        assert_eq!(config.sanitized(), config);

        // By hand, anything can get into the file.
        config.own_colors = [5, 5, 6].map(color).to_vec();
        config.own_colors.extend((100..200).map(color));
        let colors = config.sanitized().own_colors;
        assert_eq!(colors[..3], [5, 6, 100].map(color));
        assert_eq!(colors.len(), MAX_OWN_COLORS);
    }

    #[test]
    fn colors_are_written_as_people_write_them() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.json");
        let config = AppConfig {
            default_note_color: "#7c3aed".parse().expect("a color"),
            own_colors: vec![Rgb::from_u32(0x7C_3A_ED), Rgb::from_u32(0x00_B8_D9)],
            paper_tint: 1.5,
            ..AppConfig::default()
        };
        config.save(&path).expect("save");
        let json: Value =
            serde_json::from_slice(&std::fs::read(&path).expect("read")).expect("JSON");
        assert_eq!(json["default_note_color"], "#7c3aed");
        assert_eq!(
            json["own_colors"],
            serde_json::json!(["#7c3aed", "#00b8d9"])
        );
        assert_eq!(AppConfig::load(&path).expect("load"), config);
    }

    #[test]
    fn save_then_load_round_trips() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.json");
        let config = AppConfig {
            locale: Some(Locale::TraditionalChinese),
            theme: ThemePreference::Dark,
            color_theme: ColorTheme::KohakuGems,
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
    fn settings_of_a_newer_version_stay_in_the_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.json");
        std::fs::write(
            &path,
            r#"{"font_size": 18, "sidebar_width": 300, "hotkeys": {"new_task": "Alt+T"}}"#,
        )
        .expect("write");
        let mut config = AppConfig::load(&path).expect("load");
        config.font_size = 20;
        config.hotkeys.new_note = None;
        config.save(&path).expect("save");

        let json: Value =
            serde_json::from_slice(&std::fs::read(&path).expect("read")).expect("JSON");
        assert_eq!(json["font_size"], 20);
        assert_eq!(json["sidebar_width"], 300);
        assert_eq!(json["hotkeys"]["new_task"], "Alt+T");
        assert_eq!(json["hotkeys"]["new_note"], Value::Null);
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
        assert_eq!(config.color_theme, ColorTheme::Floret);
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

    fn load_text(contents: &str) -> Result<LoadedConfig> {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.json");
        std::fs::write(&path, contents).expect("write");
        AppConfig::load_reporting(&path)
    }

    /// Every field set away from its default. Deliberately without
    /// `..Default::default()`: a new field must be added here.
    fn fully_customized() -> AppConfig {
        AppConfig {
            schema_version: CONFIG_SCHEMA_VERSION + 1,
            locale: Some(Locale::TraditionalChinese),
            theme: ThemePreference::Dark,
            color_theme: ColorTheme::KohakuGems,
            launch_at_login: true,
            default_note_color: NoteColor::Blue,
            own_colors: vec![Rgb::from_u32(0x7C_3A_ED)],
            paper_tint: 1.5,
            hotkeys: HotkeyConfig {
                new_note: Some("Alt+N".into()),
                toggle_notes: None,
                toggle_main: Some("Alt+M".into()),
            },
            close_to_tray: false,
            check_for_updates: false,
            default_view_mode: ViewMode::Preview,
            font_size: 18,
            tab_indent_size: 4,
            auto_save: false,
            auto_save_delay_ms: 1200,
            tile_render_markdown: false,
            tile_double_click_to_edit: false,
            tile_opacity: 0.75,
            tile_links: true,
            tile_link_resonance: false,
            tile_snapping: true,
            render_raw_html: false,
            data_dir_override: Some(absolute_dir()),
            ui_scale: 1.35,
            ui_font_family: Some("Noto Sans TC".into()),
            editor_font_family: Some("JetBrains Mono".into()),
        }
    }

    #[test]
    fn every_field_is_read_from_disk() {
        let config = fully_customized();
        let json = serde_json::to_value(&config).expect("serialize");
        let defaults = serde_json::to_value(AppConfig::default()).expect("serialize");
        let fields = json.as_object().expect("object");
        let default_fields = defaults.as_object().expect("object");
        assert!(
            fields.keys().eq(default_fields.keys()),
            "a field missing from the serialized defaults is never loaded"
        );
        for (key, value) in fields {
            assert_ne!(value, &defaults[key], "{key} must differ from its default");
        }
        for (key, value) in json["hotkeys"].as_object().expect("object") {
            assert_ne!(value, &defaults["hotkeys"][key], "hotkeys.{key}");
        }

        let loaded = load_text(&json.to_string()).expect("load");
        assert_eq!(loaded.ignored, Vec::<String>::new());
        assert_eq!(loaded.config, config);
    }

    #[test]
    fn one_bad_field_keeps_all_the_others() {
        let json = serde_json::to_value(fully_customized()).expect("serialize");
        let defaults = serde_json::to_value(AppConfig::default()).expect("serialize");
        for key in json.as_object().expect("object").keys() {
            if key == "data_dir_override" {
                continue;
            }
            let mut broken = json.clone();
            broken[key] = serde_json::json!([{}]);
            let loaded = load_text(&broken.to_string()).expect("load");
            assert_eq!(loaded.ignored, [key.as_str()]);

            let mut expected = json.clone();
            expected[key] = defaults[key].clone();
            let expected: AppConfig = serde_json::from_value(expected).expect("parse");
            assert_eq!(loaded.config, expected, "{key}");
        }
    }

    #[test]
    fn unknown_enum_values_fall_back_to_the_default() {
        let loaded = load_text(
            r#"{"theme": "Dark", "default_view_mode": "kanban", "locale": "fr",
                "default_note_color": "plaid", "font_size": 18}"#,
        )
        .expect("load");
        let mut ignored = loaded.ignored;
        ignored.sort();
        assert_eq!(
            ignored,
            ["default_note_color", "default_view_mode", "locale", "theme"]
        );
        assert_eq!(
            loaded.config,
            AppConfig {
                font_size: 18,
                ..AppConfig::default()
            }
        );
    }

    #[test]
    fn a_bad_hotkey_keeps_its_neighbors() {
        let loaded = load_text(
            r#"{"hotkeys": {"new_note": 5, "toggle_notes": "Alt+H", "toggle_main": null},
                "close_to_tray": false}"#,
        )
        .expect("load");
        assert_eq!(loaded.ignored, ["hotkeys.new_note"]);
        assert_eq!(
            loaded.config.hotkeys.new_note,
            HotkeyConfig::default().new_note
        );
        assert_eq!(loaded.config.hotkeys.toggle_notes.as_deref(), Some("Alt+H"));
        assert!(!loaded.config.close_to_tray);

        for bad in ["null", r#"["Alt+N"]"#, r#""Alt+N""#] {
            let loaded = load_text(&format!(r#"{{"hotkeys": {bad}}}"#)).expect("load");
            assert_eq!(loaded.ignored, ["hotkeys"], "{bad}");
            assert_eq!(loaded.config.hotkeys, HotkeyConfig::default(), "{bad}");
        }
    }

    #[test]
    fn unrepresentable_integers_are_clamped_and_rounded() {
        let cases = [
            ("-1", 10, 2, 150),
            ("-2.5", 10, 2, 150),
            ("300", 32, 8, 300),
            ("70000", 32, 8, 5000),
            ("1e30", 32, 8, 5000),
        ];
        for (raw, font_size, tab_indent_size, auto_save_delay_ms) in cases {
            let loaded = load_text(&format!(
                r#"{{"font_size": {raw}, "tab_indent_size": {raw}, "auto_save_delay_ms": {raw}}}"#
            ))
            .expect("load");
            assert!(loaded.ignored.is_empty(), "{raw}: {:?}", loaded.ignored);
            assert_eq!(loaded.config.font_size, font_size, "{raw}");
            assert_eq!(loaded.config.tab_indent_size, tab_indent_size, "{raw}");
            assert_eq!(
                loaded.config.auto_save_delay_ms, auto_save_delay_ms,
                "{raw}"
            );
        }
        let loaded = load_text(
            r#"{"font_size": 14.5, "tab_indent_size": 3.4, "auto_save_delay_ms": 800.6}"#,
        )
        .expect("load");
        assert!(loaded.ignored.is_empty());
        assert_eq!(loaded.config.font_size, 15);
        assert_eq!(loaded.config.tab_indent_size, 3);
        assert_eq!(loaded.config.auto_save_delay_ms, 801);
    }

    #[test]
    fn every_integer_setting_accepts_negative_numbers() {
        let defaults = serde_json::to_value(AppConfig::default()).expect("serialize");
        for (key, value) in defaults.as_object().expect("object") {
            // The schema version is not a setting and has no range.
            if key == "schema_version" || !value.is_u64() {
                continue;
            }
            let loaded = load_text(&format!(r#"{{"{key}": -1}}"#)).expect("load");
            assert!(loaded.ignored.is_empty(), "{key} is not clamped");
        }
    }

    #[test]
    fn a_leading_bom_is_skipped() {
        let loaded = load_text("\u{feff}{\"font_size\": 18}").expect("load");
        assert!(loaded.ignored.is_empty());
        assert_eq!(loaded.config.font_size, 18);
    }

    #[test]
    fn a_data_dir_override_of_the_wrong_type_is_an_error() {
        for bad in ["5", "true", r#"["/notes"]"#, r#"{"path": "/notes"}"#] {
            let result = load_text(&format!(r#"{{"data_dir_override": {bad}}}"#));
            assert!(matches!(result, Err(CoreError::Json { .. })), "{bad}");
        }
        let loaded = load_text(r#"{"data_dir_override": null}"#).expect("load");
        assert_eq!(loaded.config.data_dir_override, None);
        assert!(loaded.ignored.is_empty());

        // A relative folder is not used either, and that is reported.
        let loaded = load_text(r#"{"data_dir_override": "notes"}"#).expect("load");
        assert_eq!(loaded.config.data_dir_override, None);
        assert_eq!(loaded.ignored, [DATA_DIR_OVERRIDE]);
    }

    #[test]
    fn a_top_level_that_is_not_an_object_is_an_error() {
        for bad in ["", "[]", "null", "5", r#""text""#, "{} trailing"] {
            assert!(
                matches!(load_text(bad), Err(CoreError::Json { .. })),
                "{bad}"
            );
        }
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
