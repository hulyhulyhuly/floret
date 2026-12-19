//! Floret desktop application entry point.

// Windows release builds are GUI programs: no console window opens with
// them (e.g. at login). `cli::run` reattaches to the parent console for
// command-line output. Debug builds keep their console for logs.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

// GPUI's derive macros and `actions!` expand to `gpui::...` paths. Aliasing the
// Kit as `gpui` makes those paths resolve through the facade whichever GPUI
// backend gpui-kit is built on, so the app never depends on GPUI directly.
extern crate gpui_kit as gpui;

mod actions;
mod assets;
mod cli;
mod commands;
mod keycaps;
mod library;
mod markdown_plugins;
mod platform_runtime;
mod state;
mod text;
mod theme;
mod views;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc::Receiver;

use anyhow::Context as _;
use floret_core::CoreError;
use floret_core::config::AppConfig;
use floret_core::i18n::Locale;
use floret_core::storage::AppDirs;
use floret_platform::single_instance::{
    InstanceGuard as _, InstanceMessage, InstanceRole, NativeInstanceGuard,
};
use gpui_kit::{App, AppContext as _};

use crate::state::{AppState, FloretAppGlobal};
use crate::text::{AppText, format_template};

/// Overrides the platform data folders; see [`app_dirs`].
const HOME_ENV: &str = "FLORET_HOME";

fn main() -> ExitCode {
    match cli::run(std::env::args_os().skip(1)) {
        cli::Invocation::Gui { open_file, hidden } => {
            if let Err(err) = run(open_file, hidden) {
                cli::print_stderr(&format!("floret: {err:#}"));
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        cli::Invocation::Exit(code) => code,
    }
}

fn run(open_file: Option<PathBuf>, hidden: bool) -> anyhow::Result<()> {
    init_tracing()?;
    tracing::info!(
        version = floret_core::VERSION,
        os = ?floret_platform::Os::current(),
        hidden,
        "starting {}",
        floret_core::APP_NAME,
    );
    // Resolve against our working directory: the primary has its own.
    let open_file = open_file.map(|path| std::path::absolute(&path).unwrap_or(path));

    let (guard, instance_messages) = match NativeInstanceGuard::acquire(floret_core::APP_ID) {
        Ok((guard, receiver)) => (Some(guard), receiver),
        Err(error) => {
            // Better two windows than none.
            tracing::warn!(%error, "single-instance check unavailable; starting anyway");
            (None, None)
        }
    };
    if let Some(guard) = guard
        .as_ref()
        .filter(|guard| guard.role() == InstanceRole::Secondary)
    {
        let message = match open_file {
            Some(path) => InstanceMessage::OpenFile(path),
            // A login item starting while Floret already runs must not pop
            // the main window up.
            None if hidden => {
                tracing::info!("already running; nothing to do for a hidden start");
                return Ok(());
            }
            None => InstanceMessage::Activate,
        };
        guard
            .notify_primary(&message)
            .context("Floret is already running but did not respond")?;
        tracing::info!(?message, "handed off to the running instance");
        return Ok(());
    }

    // Explicit: GPUI would otherwise quit when the last window closes (on
    // Windows and Linux), even while the tray icon keeps the app reachable
    // or while a window is being replaced. `commands` decides when to quit.
    gpui_kit::application()
        .with_quit_mode(gpui_kit::QuitMode::Explicit)
        .with_assets(assets::FloretAssets)
        .run(move |cx: &mut App| {
            if let Err(error) = start(guard, instance_messages, open_file.as_deref(), hidden, cx) {
                tracing::error!("failed to start: {error:#}");
                cli::print_stderr(&format!("floret: {error:#}"));
                cx.quit();
            }
        });
    Ok(())
}

/// Everything after the event loop is up, in dependency order.
fn start(
    guard: Option<NativeInstanceGuard>,
    instance_messages: Option<Receiver<InstanceMessage>>,
    open_file: Option<&Path>,
    hidden: bool,
    cx: &mut App,
) -> anyhow::Result<()> {
    gpui_kit::init(cx);
    actions::register_keybindings(cx);

    let dirs = app_dirs()?;
    let (config, config_problem) = load_config(&dirs);
    let locale = state::resolve_locale(&config);
    let mut library = state::open_library(&config, &dirs).context("opening the notes folder")?;
    // With the settings lost, the default folder may not be where the notes
    // are (`data_dir_override`): an empty one is no sign of a first launch.
    if config_problem.is_none() {
        match library.store().seed_welcome_note_if_empty(locale) {
            Ok(Some(_)) => library.reload().context("loading the welcome note")?,
            Ok(None) => {}
            Err(error) => tracing::warn!(%error, "could not create the welcome note"),
        }
    }

    gpui_kit::component::set_locale(locale.tag());
    theme::sync_theme(&config, Some(cx.window_appearance()), cx);
    if config.launch_at_login
        && let Err(error) = platform_runtime::sync_autostart(true)
    {
        // Re-registering repairs an entry that points at a moved binary.
        tracing::warn!(%error, "could not refresh the launch-at-login entry");
    }

    let hotkeys = config.hotkeys.clone();
    let state = cx.new(|_| {
        let mut state = AppState::new(dirs, config, locale, library);
        if let Some(problem) = &config_problem {
            state.push_startup_notice(problem.notice(locale));
        }
        state
    });
    cx.set_global(FloretAppGlobal {
        state: state.clone(),
    });
    commands::install(&state, cx);
    platform_runtime::install(guard, instance_messages, locale, &hotkeys, cx);
    platform_runtime::start_platform_event_pump(cx);

    let restored_tiles = commands::restore_tiles(cx);
    match open_file {
        Some(path) => commands::open_file(path, cx),
        None if commands::should_open_main_window(
            hidden,
            platform_runtime::tray_active(cx),
            restored_tiles,
        ) =>
        {
            views::main_window::open_or_focus_main_window(cx);
        }
        None => tracing::info!(restored_tiles, "started hidden"),
    }
    if !hidden || open_file.is_some() {
        cx.activate(true);
    }
    Ok(())
}

/// `FLORET_HOME` relocates every app folder (config, notes, images) under one
/// root. It exists for portable installs and for smoke tests that must not
/// touch the user's real library.
fn app_dirs() -> anyhow::Result<AppDirs> {
    match std::env::var_os(HOME_ENV) {
        Some(root) if !root.is_empty() => Ok(AppDirs::rooted_at(PathBuf::from(root))),
        _ => AppDirs::from_platform().context("locating the app folders"),
    }
}

/// The saved settings, or the defaults and what went wrong; see
/// [`load_config_or_quarantine`].
fn load_config(dirs: &AppDirs) -> (AppConfig, Option<ConfigProblem>) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let (config, problem) = load_config_or_quarantine(&dirs.config_file(), now);
    if let Some(problem) = &problem {
        tracing::warn!(?problem, "settings file unusable; using defaults");
    }
    (config, problem)
}

/// Why the saved settings are not in use.
#[derive(Debug)]
enum ConfigProblem {
    /// The file is not valid settings JSON. It was moved aside to
    /// `kept_as` (`None` if that failed), so saving the defaults now in use
    /// cannot destroy what the user may want to repair.
    Damaged {
        error: CoreError,
        kept_as: Option<PathBuf>,
    },
    /// The file could not be read (permissions, I/O); it was left alone.
    Unreadable(CoreError),
}

impl ConfigProblem {
    /// The warning shown to the user once the main window opens.
    fn notice(&self, locale: Locale) -> String {
        match self {
            Self::Damaged {
                kept_as: Some(path),
                ..
            } => format_template(
                AppText::ConfigRecovered.get(locale),
                &[("path", &path.display())],
            ),
            Self::Damaged { error, .. } | Self::Unreadable(error) => {
                format_template(AppText::ConfigUnreadable.get(locale), &[("error", error)])
            }
        }
    }
}

/// Loads the settings at `path`, falling back to the defaults. A file that
/// is not valid settings JSON is renamed to
/// `<name>.corrupt-<unix_secs>` first (never replacing another file), so
/// the next settings change does not overwrite it.
fn load_config_or_quarantine(path: &Path, unix_secs: u64) -> (AppConfig, Option<ConfigProblem>) {
    let problem = match AppConfig::load(path) {
        Ok(config) => return (config, None),
        Err(error @ CoreError::Json { .. }) => {
            let kept_as = quarantine(path, unix_secs)
                .inspect_err(|rename_error| {
                    tracing::error!(%rename_error, "could not move the damaged settings aside");
                })
                .ok();
            ConfigProblem::Damaged { error, kept_as }
        }
        Err(error) => ConfigProblem::Unreadable(error),
    };
    (AppConfig::default(), Some(problem))
}

/// Renames `path` to a free `<name>.corrupt-<unix_secs>[-<n>]` next to it.
fn quarantine(path: &Path, unix_secs: u64) -> std::io::Result<PathBuf> {
    let name = path
        .file_name()
        .ok_or_else(|| std::io::Error::other("the settings path has no file name"))?;
    for attempt in 0..100_u32 {
        let mut target_name = name.to_os_string();
        target_name.push(format!(".corrupt-{unix_secs}"));
        if attempt > 0 {
            target_name.push(format!("-{attempt}"));
        }
        let target = path.with_file_name(target_name);
        // `rename` replaces an existing target; earlier copies are kept.
        if std::fs::symlink_metadata(&target).is_ok() {
            continue;
        }
        std::fs::rename(path, &target)?;
        return Ok(target);
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "too many damaged settings files are already kept",
    ))
}

fn init_tracing() -> anyhow::Result<()> {
    use std::io::IsTerminal as _;

    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    // Diagnostics belong on stderr; stdout is reserved for explicit CLI output.
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .try_init()
        .map_err(|err| anyhow::anyhow!(err))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_765_000_000;

    fn config_file(contents: Option<&str>) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("config.json");
        if let Some(contents) = contents {
            std::fs::write(&path, contents).expect("write config");
        }
        (dir, path)
    }

    #[test]
    fn valid_or_missing_settings_load_without_a_problem() {
        let (_dir, path) = config_file(None);
        let (config, problem) = load_config_or_quarantine(&path, NOW);
        assert!(problem.is_none());
        assert_eq!(config, AppConfig::default());
        assert!(!path.exists(), "loading does not create the file");

        let mut custom = AppConfig::default();
        custom.close_to_tray = !custom.close_to_tray;
        custom.save(&path).expect("save");
        let (config, problem) = load_config_or_quarantine(&path, NOW);
        assert!(problem.is_none());
        assert_eq!(config, custom);
    }

    #[test]
    fn damaged_settings_are_moved_aside_and_defaults_used() {
        let (dir, path) = config_file(Some("{ not json"));
        let (config, problem) = load_config_or_quarantine(&path, NOW);
        assert_eq!(config, AppConfig::default());
        let kept = dir.path().join(format!("config.json.corrupt-{NOW}"));
        match problem {
            Some(ConfigProblem::Damaged {
                kept_as: Some(ref kept_as),
                ..
            }) => assert_eq!(kept_as, &kept),
            other => panic!("unexpected {other:?}"),
        }
        assert!(!path.exists(), "the next save starts a fresh file");
        assert_eq!(std::fs::read_to_string(&kept).expect("kept"), "{ not json");
        let notice = problem.expect("problem").notice(Locale::English);
        assert!(notice.contains(&kept.display().to_string()), "{notice}");
    }

    #[test]
    fn earlier_damaged_copies_are_never_replaced() {
        let (dir, path) = config_file(Some("first"));
        load_config_or_quarantine(&path, NOW);
        std::fs::write(&path, "second").expect("write");
        let (_, problem) = load_config_or_quarantine(&path, NOW);
        let second = dir.path().join(format!("config.json.corrupt-{NOW}-1"));
        assert!(matches!(
            problem,
            Some(ConfigProblem::Damaged { kept_as: Some(ref kept_as), .. }) if kept_as == &second
        ));
        let read = |name: String| std::fs::read_to_string(dir.path().join(name)).expect("kept");
        assert_eq!(read(format!("config.json.corrupt-{NOW}")), "first");
        assert_eq!(read(format!("config.json.corrupt-{NOW}-1")), "second");
    }

    #[test]
    fn unreadable_settings_are_left_alone() {
        // A directory where the file should be: reading fails with I/O.
        let (dir, path) = config_file(None);
        std::fs::create_dir(&path).expect("dir");
        let (config, problem) = load_config_or_quarantine(&path, NOW);
        assert_eq!(config, AppConfig::default());
        assert!(matches!(problem, Some(ConfigProblem::Unreadable(_))));
        assert!(path.is_dir(), "not renamed");
        assert_eq!(std::fs::read_dir(dir.path()).expect("list").count(), 1);
    }
}
