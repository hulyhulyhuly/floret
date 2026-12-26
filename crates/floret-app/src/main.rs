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
mod integrations;
mod keycaps;
mod library;
mod markdown_plugins;
mod pending;
mod platform_runtime;
mod state;
#[cfg(test)]
mod test_app;
mod text;
mod theme;
mod updates;
mod views;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use anyhow::Context as _;
use floret_core::CoreError;
use floret_core::config::{AppConfig, DATA_DIR_OVERRIDE, LoadedConfig};
use floret_core::i18n::Locale;
use floret_core::storage::{AppDirs, HOME_ENV};
use floret_platform::single_instance::{
    InstanceGuard as _, InstanceMessage, InstanceRole, NativeInstanceGuard, quit_running_primary,
};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{App, AppContext as _};

use crate::cli::GuiStart;
use crate::state::{AppState, FloretAppGlobal};
use crate::text::{AppText, format_template};

/// How long `--quit` waits for the running instance.
const QUIT_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a new version waits for the one it replaces.
const PREDECESSOR_TIMEOUT: Duration = Duration::from_secs(30);

fn main() -> ExitCode {
    let result = match cli::run(std::env::args_os().skip(1)) {
        cli::Invocation::Gui(start) => run(start),
        cli::Invocation::Quit => quit_running_instance(),
        cli::Invocation::Exit(code) => return code,
    };
    if let Err(err) = result {
        cli::print_stderr(&format!("floret: {err:#}"));
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

/// `--quit`, for installers, which are about to replace the program.
fn quit_running_instance() -> anyhow::Result<()> {
    if !quit_running_primary(floret_core::APP_ID, QUIT_TIMEOUT)? {
        anyhow::bail!("the running Floret did not quit");
    }
    // It is no longer the running instance, but its process may take a moment
    // longer to end, and its program file is in use until then.
    std::thread::sleep(Duration::from_millis(500));
    Ok(())
}

/// `--home`, else a non-empty `FLORET_HOME`, made absolute: the login entry
/// carries it into a session with another working directory.
fn portable_home(flag: Option<PathBuf>, env: Option<OsString>) -> Option<PathBuf> {
    flag.or_else(|| env.filter(|value| !value.is_empty()).map(PathBuf::from))
        .map(|home| std::path::absolute(&home).unwrap_or(home))
}

fn run(mut start_as: GuiStart) -> anyhow::Result<()> {
    init_tracing()?;
    tracing::info!(
        version = floret_core::VERSION,
        os = ?floret_platform::Os::current(),
        hidden = start_as.hidden,
        after_update = start_as.after_update,
        "starting {}",
        floret_core::APP_NAME,
    );
    // Resolve against our working directory: the primary has its own.
    start_as.open_file = start_as
        .open_file
        .map(|path| std::path::absolute(&path).unwrap_or(path));

    let wait_for_predecessor = if start_as.after_update {
        PREDECESSOR_TIMEOUT
    } else {
        Duration::ZERO
    };
    let election = NativeInstanceGuard::acquire_within(floret_core::APP_ID, wait_for_predecessor);
    let (guard, instance_messages) = match election {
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
        let message = match start_as.open_file {
            Some(path) => InstanceMessage::OpenFile(path),
            // A login item starting while Floret already runs must not pop
            // the main window up.
            None if start_as.hidden => {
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

    // `--home` and `FLORET_HOME` relocate every folder (portable installs,
    // smoke tests); `floret-cli` resolves the same way, so both see one
    // library.
    start_as.home = portable_home(start_as.home, std::env::var_os(HOME_ENV));
    platform_runtime::set_portable_home(start_as.home.clone());

    // Explicit: GPUI would otherwise quit when the last window closes (on
    // Windows and Linux), even while the tray icon keeps the app reachable
    // or while a window is being replaced. `commands` decides when to quit.
    let application = gpui_kit::application()
        .with_quit_mode(gpui_kit::QuitMode::Explicit)
        .with_assets(assets::FloretAssets);
    // macOS delivers documents opened from Finder as events, possibly before
    // the app has finished launching; the event pump picks them up.
    let (opened_sender, opened_files) = std::sync::mpsc::channel();
    application.on_open_urls(move |urls| {
        for path in platform_runtime::file_paths_from_urls(&urls) {
            // Only fails while quitting, when nothing can open it anyway.
            let _ = opened_sender.send(path);
        }
    });
    // A bundled app is not started twice on macOS, so opening it again arrives
    // here and not through the single-instance channel.
    application.on_reopen(commands::reopen);
    application.run(move |cx: &mut App| {
        let inbox = platform_runtime::Inbox {
            instance_guard: guard,
            instance_messages,
            opened_files,
        };
        if let Err(error) = start(start_as, inbox, cx) {
            tracing::error!("failed to start: {error:#}");
            cli::print_stderr(&format!("floret: {error:#}"));
            cx.quit();
        }
    });
    Ok(())
}

/// Everything after the event loop is up, in dependency order.
fn start(start_as: GuiStart, inbox: platform_runtime::Inbox, cx: &mut App) -> anyhow::Result<()> {
    let GuiStart {
        open_file,
        hidden,
        home,
        after_update,
    } = start_as;
    gpui_kit::init(cx);
    actions::register_keybindings(cx);

    let dirs = AppDirs::resolve_with_home(home.as_deref().map(Path::as_os_str))
        .context("locating the app folders")?;
    let (config, config_problem) = load_config(&dirs);
    let locale = state::resolve_locale(&config);
    let mut library = state::open_library(&config, &dirs).context("opening the notes folder")?;
    // Without the configured data folder, an empty default one is no sign of a
    // first launch: the notes are somewhere else.
    if !config_problem
        .as_ref()
        .is_some_and(ConfigProblem::lost_data_dir)
    {
        match library.store().seed_welcome_note_if_empty(locale) {
            Ok(Some(_)) => {
                library.reload().context("loading the welcome note")?;
            }
            Ok(None) => {}
            Err(error) => tracing::warn!(%error, "could not create the welcome note"),
        }
    }

    gpui_kit::component::set_locale(locale.tag());
    theme::add_fonts(cx);
    theme::sync_theme(&config, Some(cx.window_appearance()), cx);
    if config.launch_at_login
        && let Err(error) = platform_runtime::repair_autostart()
    {
        // Repairs an entry that points at a moved binary.
        tracing::warn!(%error, "could not refresh the launch-at-login entry");
    }

    let hotkeys = config.hotkeys.clone();
    let state = cx.new(|_| {
        let mut state = AppState::new(dirs, config, locale, library);
        if after_update {
            let version = [("version", &floret_core::VERSION as &dyn std::fmt::Display)];
            let message = format_template(AppText::UpdateDone.get(locale), &version);
            state.push_startup_notice(message, false);
        }
        if let Some(problem) = &config_problem {
            state.push_startup_notice(problem.notice(locale), true);
        }
        state
    });
    cx.set_global(FloretAppGlobal {
        state: state.clone(),
    });
    let data_dir = state.read(cx).store().data_dir().to_path_buf();
    commands::install(&state, cx);
    platform_runtime::install(inbox, locale, &hotkeys, &data_dir, cx.theme().is_dark(), cx);
    platform_runtime::start_platform_event_pump(cx);
    integrations::install(cx);
    updates::install(cx);
    updates::run_in_background(cx);

    let restored_tiles = commands::restore_tiles(cx);
    match open_file {
        Some(ref path) => commands::open_file(path, cx),
        None if commands::should_open_main_window(
            hidden,
            platform_runtime::tray_active(cx),
            restored_tiles,
        ) =>
        {
            if hidden && platform_runtime::tray_built(cx) {
                // Nothing shows the icon yet; a panel may still be starting.
                platform_runtime::await_tray_host(cx, |cx| {
                    if cx.windows().is_empty() {
                        views::main_window::open_or_focus_main_window(cx);
                    }
                });
            } else {
                views::main_window::open_or_focus_main_window(cx);
            }
        }
        None => tracing::info!(restored_tiles, "started hidden"),
    }
    if !hidden || open_file.is_some() {
        cx.activate(true);
    }
    Ok(())
}

/// The usable settings and what went wrong with the saved ones; see
/// [`load_config_or_quarantine`].
fn load_config(dirs: &AppDirs) -> (AppConfig, Option<ConfigProblem>) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let (config, problem) = load_config_or_quarantine(&dirs.config_file(), now);
    if let Some(problem) = &problem {
        tracing::warn!(?problem, "settings file not fully usable");
    }
    (config, problem)
}

/// Why the saved settings are not (all) in use.
#[derive(Debug)]
enum ConfigProblem {
    /// Some fields were unusable and are at their defaults. The file was
    /// copied to `kept_as` (`None` if that failed), because the next save
    /// drops what it said for them.
    PartlyIgnored {
        ignored: Vec<String>,
        kept_as: Option<PathBuf>,
    },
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
    /// Whether the settings may have named a data folder that is not in use.
    fn lost_data_dir(&self) -> bool {
        match self {
            Self::PartlyIgnored { ignored, .. } => {
                ignored.iter().any(|field| field == DATA_DIR_OVERRIDE)
            }
            Self::Damaged { .. } | Self::Unreadable(_) => true,
        }
    }

    /// The warning shown to the user once the main window opens.
    fn notice(&self, locale: Locale) -> String {
        match self {
            Self::PartlyIgnored { ignored, kept_as } => {
                let fields = ignored.join(", ");
                match kept_as {
                    Some(path) => format_template(
                        AppText::ConfigPartlyIgnored.get(locale),
                        &[("fields", &fields), ("path", &path.display())],
                    ),
                    None => format_template(
                        AppText::ConfigPartlyIgnoredNoBackup.get(locale),
                        &[("fields", &fields)],
                    ),
                }
            }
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
/// the next settings change does not overwrite it. A file with only some
/// unusable fields is copied there instead and the rest of it is used.
fn load_config_or_quarantine(path: &Path, unix_secs: u64) -> (AppConfig, Option<ConfigProblem>) {
    let problem = match AppConfig::load_reporting(path) {
        Ok(LoadedConfig { config, ignored }) => {
            let problem = (!ignored.is_empty()).then(|| {
                let kept_as = back_up(path, unix_secs)
                    .inspect_err(|copy_error| {
                        tracing::error!(%copy_error, "could not back up the settings");
                    })
                    .ok();
                ConfigProblem::PartlyIgnored { ignored, kept_as }
            });
            return (config, problem);
        }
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
    let target = free_quarantine_path(path, unix_secs)?;
    std::fs::rename(path, &target)?;
    Ok(target)
}

/// Like [`quarantine`], but leaves `path` in place. The file stays as it is
/// until the settings are next changed, so an identical copy made by an
/// earlier start is used again instead of adding one with every start.
fn back_up(path: &Path, unix_secs: u64) -> std::io::Result<PathBuf> {
    if let Some(kept) = identical_copy(path)? {
        return Ok(kept);
    }
    let target = free_quarantine_path(path, unix_secs)?;
    std::fs::copy(path, &target)?;
    Ok(target)
}

/// A copy of `path` kept earlier that still has the same contents.
fn identical_copy(path: &Path) -> std::io::Result<Option<PathBuf>> {
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        return Ok(None);
    };
    let contents = std::fs::read(path)?;
    let prefix = format!("{}.corrupt-", name.to_string_lossy());
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().starts_with(&prefix)
            && std::fs::read(entry.path()).is_ok_and(|kept| kept == contents)
        {
            return Ok(Some(entry.path()));
        }
    }
    Ok(None)
}

/// A name for [`quarantine`] and [`back_up`] that no file has yet: both
/// renaming and copying would replace an existing one.
fn free_quarantine_path(path: &Path, unix_secs: u64) -> std::io::Result<PathBuf> {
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
        if std::fs::symlink_metadata(&target).is_err() {
            return Ok(target);
        }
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
        // Whoever started Floret may be gone and stderr with it. Reporting
        // the failed write, the default, would then panic in `eprintln!`.
        .log_internal_errors(false)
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
    fn home_flag_wins_over_the_environment_and_becomes_absolute() {
        let env = || Some(OsString::from("from-env"));
        let absolute = |path: &str| std::path::absolute(path).expect("absolute");
        assert_eq!(
            portable_home(Some("flag".into()), env()),
            Some(absolute("flag"))
        );
        assert_eq!(portable_home(None, env()), Some(absolute("from-env")));
        assert_eq!(portable_home(None, Some(OsString::new())), None);
        assert_eq!(portable_home(None, None), None);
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
    fn partly_invalid_settings_are_backed_up_and_the_rest_used() {
        let original = r#"{"theme": "Dark", "font_size": 18}"#;
        let (dir, path) = config_file(Some(original));
        let (config, problem) = load_config_or_quarantine(&path, NOW);
        assert_eq!(config.font_size, 18);

        let kept = dir.path().join(format!("config.json.corrupt-{NOW}"));
        let problem = problem.expect("problem");
        assert!(!problem.lost_data_dir());
        assert!(matches!(
            &problem,
            ConfigProblem::PartlyIgnored { ignored, kept_as: Some(kept_as) }
                if ignored == &["theme"] && kept_as == &kept
        ));
        for locale in Locale::ALL {
            let notice = problem.notice(locale);
            assert!(notice.contains("theme"), "{notice}");
            assert!(notice.contains(&kept.display().to_string()), "{notice}");
        }
        for file in [&path, &kept] {
            assert_eq!(std::fs::read_to_string(file).expect("read"), original);
        }

        // The next start finds the same file and does not add another copy.
        let (_, problem) = load_config_or_quarantine(&path, NOW + 60);
        assert!(matches!(
            problem,
            Some(ConfigProblem::PartlyIgnored { kept_as: Some(ref again), .. }) if again == &kept
        ));
        assert_eq!(std::fs::read_dir(dir.path()).expect("list").count(), 2);
    }

    #[test]
    fn a_dropped_data_folder_is_not_mistaken_for_a_first_launch() {
        let (_dir, path) = config_file(Some(r#"{"data_dir_override": "relative/notes"}"#));
        let (_, problem) = load_config_or_quarantine(&path, NOW);
        assert!(problem.expect("problem").lost_data_dir());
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
