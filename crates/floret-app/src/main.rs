//! Floret desktop application entry point.

// GPUI's derive macros and `actions!` expand to `gpui::...` paths. Aliasing the
// Kit as `gpui` makes those paths resolve through the facade whichever GPUI
// backend gpui-kit is built on, so the app never depends on GPUI directly.
extern crate gpui_kit as gpui;

mod actions;
mod assets;
mod cli;
mod commands;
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
use floret_core::config::AppConfig;
use floret_core::storage::AppDirs;
use floret_platform::single_instance::{
    InstanceGuard as _, InstanceMessage, InstanceRole, NativeInstanceGuard,
};
use gpui_kit::{App, AppContext as _};

use crate::state::{AppState, FloretAppGlobal};

/// Overrides the platform data folders; see [`app_dirs`].
const HOME_ENV: &str = "FLORET_HOME";

fn main() -> ExitCode {
    let action = match cli::parse(std::env::args_os().skip(1)) {
        Ok(action) => action,
        Err(err) => {
            cli::print_stderr(&format!("floret: {err}\n\n{}", cli::help_text()));
            return ExitCode::from(2);
        }
    };

    match action {
        cli::CliAction::PrintVersion => cli::print_stdout(&cli::version_text()),
        cli::CliAction::PrintHelp => cli::print_stdout(&cli::help_text()),
        cli::CliAction::Run { open_file, hidden } => {
            if let Err(err) = run(open_file, hidden) {
                cli::print_stderr(&format!("floret: {err:#}"));
                return ExitCode::FAILURE;
            }
        }
    }
    ExitCode::SUCCESS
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

    gpui_kit::application()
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
    let config = load_config(&dirs);
    let locale = state::resolve_locale(&config);
    let mut library = state::open_library(&config, &dirs).context("opening the notes folder")?;
    match library.store().seed_welcome_note_if_empty(locale) {
        Ok(Some(_)) => library.reload().context("loading the welcome note")?,
        Ok(None) => {}
        Err(error) => tracing::warn!(%error, "could not create the welcome note"),
    }

    gpui_kit::component::set_locale(locale.tag());
    theme::sync_theme(config.theme, Some(cx.window_appearance()), cx);
    if config.launch_at_login
        && let Err(error) = platform_runtime::sync_autostart(true)
    {
        // Re-registering repairs an entry that points at a moved binary.
        tracing::warn!(%error, "could not refresh the launch-at-login entry");
    }

    let hotkeys = config.hotkeys.clone();
    let state = cx.new(|_| AppState::new(dirs, config, locale, library));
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

/// The saved settings; a damaged file falls back to defaults without being
/// overwritten, so the user can still repair it.
/// `FLORET_HOME` relocates every app folder (config, notes, images) under one
/// root. It exists for portable installs and for smoke tests that must not
/// touch the user's real library.
fn app_dirs() -> anyhow::Result<AppDirs> {
    match std::env::var_os(HOME_ENV) {
        Some(root) if !root.is_empty() => Ok(AppDirs::rooted_at(PathBuf::from(root))),
        _ => AppDirs::from_platform().context("locating the app folders"),
    }
}

fn load_config(dirs: &AppDirs) -> AppConfig {
    AppConfig::load(&dirs.config_file()).unwrap_or_else(|error| {
        tracing::warn!(%error, "settings file unreadable; using defaults");
        AppConfig::default()
    })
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
