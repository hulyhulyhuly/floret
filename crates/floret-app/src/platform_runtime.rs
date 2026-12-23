//! OS integrations owned by the running app: the tray icon, global shortcuts
//! and the single-instance channel, plus the loop that feeds their events
//! into GPUI.
//!
//! `floret-platform` delivers tray, hotkey and instance events through
//! process-global channels instead of callbacks into GPUI, so a timer on the
//! main thread drains them ([`start_platform_event_pump`]) and hands each one
//! to [`crate::commands`].

use std::path::Path;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Duration;

use floret_core::config::HotkeyConfig;
use floret_core::i18n::{Locale, TextKey};
use floret_platform::PlatformError;
use floret_platform::app_icon;
use floret_platform::autostart::{Autostart as _, AutostartEntry, NativeAutostart};
use floret_platform::hotkey::{HotkeyAction, HotkeyActionMap, HotkeyRegistry, poll_hotkey_events};
use floret_platform::single_instance::{InstanceMessage, NativeInstanceGuard};
use floret_platform::tray::{
    IconImage, TrayCommand, TrayHandle, TrayMenuEntry, TraySpec, default_floret_icon,
    poll_menu_commands, poll_tray_clicks,
};
use floret_platform::watcher::DataDirWatcher;
use gpui_kit::{App, BorrowAppContext as _, Global};

/// How often OS event channels are drained. Short enough that tray clicks
/// and shortcuts feel immediate, long enough to cost nothing while idle.
const PUMP_INTERVAL: Duration = Duration::from_millis(50);

/// The OS handles; a GPUI global so they live exactly as long as the app.
pub struct PlatformRuntime {
    tray: Option<TrayHandle>,
    tray_dark: bool,
    hotkeys: Option<HotkeyRegistry>,
    hotkey_map: HotkeyActionMap,
    /// Open [`suspend_hotkeys`] calls; shortcuts are registered only at 0.
    hotkeys_suspended: usize,
    instance_messages: Option<Receiver<InstanceMessage>>,
    /// Holding the guard keeps this process the primary instance.
    _instance_guard: Option<NativeInstanceGuard>,
    /// Watches the active data folder for external edits (editors, Git, sync,
    /// `floret-cli --no-notify`).
    data_watcher: Option<DataDirWatcher>,
}

impl Global for PlatformRuntime {}

/// One OS event, decoupled from the channel it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlatformEvent {
    Tray(TrayCommand),
    TrayActivated,
    Hotkey(HotkeyAction),
    Instance(InstanceMessage),
    DataDirChanged,
}

/// A global shortcut the OS or another action refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotkeyFailure {
    pub accelerator: String,
    pub error: String,
}

/// Creates the tray and shortcut registry and installs the runtime global.
///
/// Must run inside `Application::run` (see `floret_platform`'s threading
/// rule). Neither the tray nor shortcuts are essential: failures are logged
/// and the app runs without them.
pub fn install(
    instance_guard: Option<NativeInstanceGuard>,
    instance_messages: Option<Receiver<InstanceMessage>>,
    locale: Locale,
    hotkey_config: &HotkeyConfig,
    data_dir: &Path,
    is_dark: bool,
    cx: &mut App,
) {
    let tray = build_tray(locale, is_dark);
    apply_app_icon(is_dark);
    let hotkeys = HotkeyRegistry::new()
        .inspect_err(|error| tracing::warn!(%error, "global shortcuts are unavailable"))
        .ok();
    let hotkey_map = hotkeys
        .as_ref()
        .map(HotkeyRegistry::action_map)
        .unwrap_or_default();
    let data_watcher = start_data_watcher(data_dir);
    cx.set_global(PlatformRuntime {
        tray,
        tray_dark: is_dark,
        hotkeys,
        hotkey_map,
        hotkeys_suspended: 0,
        instance_messages,
        _instance_guard: instance_guard,
        data_watcher,
    });
    for failure in apply_hotkeys(hotkey_config, cx) {
        tracing::warn!(
            accelerator = %failure.accelerator,
            error = %failure.error,
            "global shortcut not registered"
        );
    }
}

/// Replaces the active data folder watcher (e.g. after switching or migrating
/// the data directory).
pub fn watch_data_dir(dir: &Path, cx: &mut App) {
    if !cx.has_global::<PlatformRuntime>() {
        return;
    }
    cx.update_global::<PlatformRuntime, _>(|runtime, _| {
        // Release the old directory's OS handles before opening the new watch.
        runtime.data_watcher = None;
        runtime.data_watcher = start_data_watcher(dir);
    });
}

fn start_data_watcher(dir: &Path) -> Option<DataDirWatcher> {
    DataDirWatcher::watch(dir)
        .inspect_err(|error| {
            tracing::warn!(dir = %dir.display(), %error, "data folder watcher unavailable");
        })
        .ok()
}

/// Whether a tray icon exists, i.e. whether the app stays reachable with
/// every window closed.
pub fn tray_active(cx: &App) -> bool {
    cx.try_global::<PlatformRuntime>()
        .is_some_and(|runtime| runtime.tray.is_some())
}

/// Rebuilds the tray so its menu shows `locale`. Menu labels cannot be
/// changed in place through `floret-platform`, and a rebuild is cheap.
pub fn relocalize_tray(locale: Locale, cx: &mut App) {
    if !cx.has_global::<PlatformRuntime>() {
        return;
    }
    cx.update_global::<PlatformRuntime, _>(|runtime, _| {
        if runtime.tray.is_some() {
            // Drop the old icon first: both would share menu ids.
            runtime.tray = None;
            runtime.tray = build_tray(locale, runtime.tray_dark);
        }
    });
}

/// Switches the system tray icon and (on macOS) the Dock icon to match the
/// active light/dark theme mode. No-ops when the appearance has not changed.
pub fn sync_appearance_icons(is_dark: bool, cx: &mut App) {
    if !cx.has_global::<PlatformRuntime>() {
        return;
    }
    cx.update_global::<PlatformRuntime, _>(|runtime, _| {
        if runtime.tray_dark == is_dark {
            return;
        }
        runtime.tray_dark = is_dark;
        apply_app_icon(is_dark);
        if let Some(tray) = &runtime.tray
            && let Err(error) = tray.set_icon(&tray_icon_for_mode(is_dark))
        {
            tracing::warn!(%error, is_dark, "failed to update tray icon for theme change");
        }
    });
}

fn apply_app_icon(is_dark: bool) {
    if let Err(error) = app_icon::set_app_icon(crate::assets::brand_icon_bytes(is_dark)) {
        tracing::warn!(%error, is_dark, "failed to update application icon");
    }
}

/// Registers the configured global shortcuts, replacing earlier ones.
/// Returns the shortcuts that could not be registered. While shortcuts are
/// suspended this does nothing; [`resume_hotkeys`] applies the config then.
pub fn apply_hotkeys(config: &HotkeyConfig, cx: &mut App) -> Vec<HotkeyFailure> {
    if !cx.has_global::<PlatformRuntime>() {
        return Vec::new();
    }
    cx.update_global::<PlatformRuntime, _>(|runtime, _| match runtime.hotkeys.as_mut() {
        Some(registry) if runtime.hotkeys_suspended == 0 => rebind_all(registry, config),
        _ => Vec::new(),
    })
}

/// Releases every global shortcut while the user records a new one. The OS
/// hands a registered combination to its shortcut, never to the focused
/// window, so Floret's own shortcuts could otherwise not be recorded (or
/// recorded again). Calls nest; see [`resume_hotkeys`].
pub fn suspend_hotkeys(cx: &mut App) {
    if !cx.has_global::<PlatformRuntime>() {
        return;
    }
    cx.update_global::<PlatformRuntime, _>(|runtime, _| {
        runtime.hotkeys_suspended += 1;
        if runtime.hotkeys_suspended > 1 {
            return;
        }
        let Some(registry) = runtime.hotkeys.as_mut() else {
            return;
        };
        for action in HotkeyAction::ALL {
            if let Err(error) = registry.unbind(action) {
                tracing::warn!(?action, %error, "failed to release a global shortcut");
            }
        }
    });
}

/// Ends one [`suspend_hotkeys`]; the last one registers the configured
/// shortcuts again.
pub fn resume_hotkeys(cx: &mut App) {
    if !cx.has_global::<PlatformRuntime>() {
        return;
    }
    let Some(config) = crate::state::FloretAppGlobal::try_state(cx)
        .map(|state| state.read(cx).config().hotkeys.clone())
    else {
        return;
    };
    let failures = cx.update_global::<PlatformRuntime, _>(|runtime, _| {
        runtime.hotkeys_suspended = runtime.hotkeys_suspended.saturating_sub(1);
        match runtime.hotkeys.as_mut() {
            Some(registry) if runtime.hotkeys_suspended == 0 => rebind_all(registry, &config),
            _ => Vec::new(),
        }
    });
    for failure in failures {
        tracing::warn!(
            accelerator = %failure.accelerator,
            error = %failure.error,
            "global shortcut not registered"
        );
    }
}

/// Whether global shortcuts can be registered at all on this system.
pub fn hotkeys_available(cx: &App) -> bool {
    cx.try_global::<PlatformRuntime>()
        .is_some_and(|runtime| runtime.hotkeys.is_some())
}

/// Applies one shortcut edit transactionally (see
/// [`HotkeyRegistry::try_rebind`]): on error the previous shortcut stays
/// registered. `Ok(false)` means nothing was registered now, because this
/// system has no shortcut registry or shortcuts are suspended (the caller
/// may still save the choice; [`resume_hotkeys`] applies it).
pub fn rebind_hotkey(
    action: HotkeyAction,
    accelerator: Option<&str>,
    cx: &mut App,
) -> Result<bool, PlatformError> {
    if !cx.has_global::<PlatformRuntime>() {
        return Ok(false);
    }
    cx.update_global::<PlatformRuntime, _>(|runtime, _| match runtime.hotkeys.as_mut() {
        Some(registry) if runtime.hotkeys_suspended == 0 => {
            registry.try_rebind(action, accelerator).map(|()| true)
        }
        _ => Ok(false),
    })
}

/// The accelerator configured for `action`.
pub fn configured_hotkey(config: &HotkeyConfig, action: HotkeyAction) -> Option<&str> {
    match action {
        HotkeyAction::NewNote => config.new_note.as_deref(),
        HotkeyAction::ToggleNotes => config.toggle_notes.as_deref(),
        HotkeyAction::ToggleMain => config.toggle_main.as_deref(),
    }
}

/// Mutable access to the accelerator configured for `action`.
pub fn configured_hotkey_mut(
    config: &mut HotkeyConfig,
    action: HotkeyAction,
) -> &mut Option<String> {
    match action {
        HotkeyAction::NewNote => &mut config.new_note,
        HotkeyAction::ToggleNotes => &mut config.toggle_notes,
        HotkeyAction::ToggleMain => &mut config.toggle_main,
    }
}

fn rebind_all(registry: &mut HotkeyRegistry, config: &HotkeyConfig) -> Vec<HotkeyFailure> {
    let wanted = HotkeyAction::ALL.map(|action| (action, configured_hotkey(config, action)));
    // `try_rebind` keeps a working shortcut when the new one is refused.
    let mut conflicts = Vec::new();
    let mut failures = Vec::new();
    for (action, accelerator) in wanted {
        match registry.try_rebind(action, accelerator) {
            Ok(()) => {}
            Err(PlatformError::HotkeyInUse { .. }) => conflicts.push((action, accelerator)),
            Err(error) => failures.push(failure(accelerator, &error)),
        }
    }
    // An in-use conflict between our own actions means the user swapped
    // two shortcuts: free both, then bind again.
    for (action, _) in &conflicts {
        if let Err(error) = registry.unbind(*action) {
            tracing::warn!(?action, %error, "failed to release a global shortcut");
        }
    }
    for (action, accelerator) in conflicts {
        if let Err(error) = registry.try_rebind(action, accelerator) {
            failures.push(failure(accelerator, &error));
        }
    }
    failures
}

fn failure(accelerator: Option<&str>, error: &PlatformError) -> HotkeyFailure {
    HotkeyFailure {
        accelerator: accelerator.unwrap_or_default().to_owned(),
        error: error.to_string(),
    }
}

/// Adds or removes the launch-at-login entry for the running executable
/// (the AppImage file, not its temporary mount, when run as one).
/// The entry starts Floret hidden ([`crate::cli::HIDDEN_FLAG`]): logging in
/// should restore tiles and the tray icon, not pop the main window up.
pub fn sync_autostart(enabled: bool) -> anyhow::Result<()> {
    let entry = autostart_entry(floret_platform::autostart::launch_executable()?);
    NativeAutostart::new().set_enabled(&entry, enabled)?;
    Ok(())
}

fn autostart_entry(executable: std::path::PathBuf) -> AutostartEntry {
    AutostartEntry {
        app_id: floret_core::APP_ID.to_owned(),
        display_name: floret_core::APP_NAME.to_owned(),
        executable,
        args: vec![crate::cli::HIDDEN_FLAG.to_owned()],
    }
}

/// Starts the main-thread loop that drains OS events every
/// [`PUMP_INTERVAL`]; it ends with the app.
pub fn start_platform_event_pump(cx: &mut App) {
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(PUMP_INTERVAL).await;
            let events = cx.update(drain_events);
            if events.is_empty() {
                continue;
            }
            cx.update(|cx| {
                crate::commands::handle_platform_events(events, cx);
            });
        }
    })
    .detach();
}

/// Collects every pending OS event. Dispatch happens separately so no
/// handler runs while the runtime global is borrowed.
fn drain_events(cx: &mut App) -> Vec<PlatformEvent> {
    if !cx.has_global::<PlatformRuntime>() {
        return Vec::new();
    }
    let mut events: Vec<PlatformEvent> = poll_menu_commands()
        .into_iter()
        .map(PlatformEvent::Tray)
        .collect();
    if poll_tray_clicks() {
        events.push(PlatformEvent::TrayActivated);
    }
    cx.update_global::<PlatformRuntime, _>(|runtime, _| {
        events.extend(
            poll_hotkey_events(&runtime.hotkey_map)
                .into_iter()
                .map(|event| PlatformEvent::Hotkey(event.action)),
        );
        if let Some(receiver) = &runtime.instance_messages {
            loop {
                match receiver.try_recv() {
                    Ok(message) => events.push(PlatformEvent::Instance(message)),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        tracing::warn!("single-instance listener stopped");
                        runtime.instance_messages = None;
                        break;
                    }
                }
            }
        }
        if runtime
            .data_watcher
            .as_ref()
            .is_some_and(DataDirWatcher::drain)
        {
            events.push(PlatformEvent::DataDirChanged);
        }
    });
    events
}

/// The tray, or `None` (logged) where the desktop has no tray support.
fn build_tray(locale: Locale, is_dark: bool) -> Option<TrayHandle> {
    TrayHandle::build(&tray_spec(locale, is_dark))
        .inspect_err(|error| tracing::warn!(%error, "tray icon unavailable"))
        .ok()
}

fn tray_icon_for_mode(is_dark: bool) -> IconImage {
    IconImage::decode(crate::assets::brand_mark_bytes(is_dark)).unwrap_or_else(|error| {
        tracing::warn!(%error, is_dark, "embedded brand mark failed to decode; using fallback");
        default_floret_icon()
    })
}

fn tray_spec(locale: Locale, is_dark: bool) -> TraySpec {
    let command = |command: TrayCommand, key: TextKey| TrayMenuEntry::Command {
        command,
        label: locale.tr(key).to_owned(),
    };
    TraySpec {
        tooltip: locale.tr(TextKey::TrayTooltip).to_owned(),
        icon: tray_icon_for_mode(is_dark),
        entries: vec![
            command(TrayCommand::OpenMain, TextKey::TrayOpenMainWindow),
            command(TrayCommand::NewNote, TextKey::TrayNewNote),
            TrayMenuEntry::Separator,
            command(TrayCommand::ShowAll, TextKey::TrayShowNotes),
            command(TrayCommand::HideAll, TextKey::TrayHideNotes),
            TrayMenuEntry::Separator,
            command(TrayCommand::Settings, TextKey::TraySettings),
            TrayMenuEntry::Separator,
            command(TrayCommand::Quit, TextKey::TrayQuit),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn autostart_entry_starts_hidden() {
        let entry = autostart_entry(std::path::PathBuf::from("floret"));
        assert_eq!(entry.args, [crate::cli::HIDDEN_FLAG]);
        assert_eq!(entry.app_id, floret_core::APP_ID);
        // The flag the entry passes must parse back as a hidden start.
        let parsed = crate::cli::parse(entry.args.iter().map(std::ffi::OsString::from));
        assert_eq!(
            parsed,
            Ok(crate::cli::CliAction::Run {
                open_file: None,
                hidden: true
            })
        );
    }

    #[test]
    fn every_action_maps_to_its_config_field() {
        let mut config = HotkeyConfig {
            new_note: Some("Alt+1".into()),
            toggle_notes: Some("Alt+2".into()),
            toggle_main: Some("Alt+3".into()),
        };
        let expected = ["Alt+1", "Alt+2", "Alt+3"];
        for (action, expected) in [
            HotkeyAction::NewNote,
            HotkeyAction::ToggleNotes,
            HotkeyAction::ToggleMain,
        ]
        .into_iter()
        .zip(expected)
        {
            assert_eq!(configured_hotkey(&config, action), Some(expected));
            *configured_hotkey_mut(&mut config, action) = None;
            assert_eq!(configured_hotkey(&config, action), None);
        }
    }

    #[test]
    fn tray_icons_decode_for_light_and_dark_modes() {
        let dark = tray_icon_for_mode(true);
        let light = tray_icon_for_mode(false);
        assert_eq!(dark.size(), (64, 64));
        assert_eq!(light.size(), (64, 64));
        assert_ne!(dark, light, "light and dark tray icons should differ");
    }

    #[test]
    fn tray_menu_is_localized_and_offers_every_command() {
        for locale in Locale::ALL {
            let spec = tray_spec(locale, false);
            assert_eq!(spec.tooltip, locale.tr(TextKey::TrayTooltip));
            let commands: Vec<TrayCommand> = spec
                .entries
                .iter()
                .filter_map(|entry| match entry {
                    TrayMenuEntry::Command { command, label } => {
                        assert!(!label.trim().is_empty());
                        Some(*command)
                    }
                    TrayMenuEntry::Separator => None,
                })
                .collect();
            for command in TrayCommand::ALL {
                assert!(commands.contains(&command), "{command:?} missing");
            }
        }
    }
}
