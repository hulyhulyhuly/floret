//! OS integrations owned by the running app: the tray icon, global shortcuts
//! and the single-instance channel, plus the loop that feeds their events
//! into GPUI.
//!
//! `floret-platform` delivers tray, hotkey and instance events through
//! process-global channels instead of callbacks into GPUI, so a timer on the
//! main thread drains them ([`start_platform_event_pump`]) and hands each one
//! to [`crate::commands`].

use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Duration;

use floret_core::config::HotkeyConfig;
use floret_core::i18n::{Locale, TextKey};
use floret_platform::PlatformError;
use floret_platform::autostart::{Autostart as _, AutostartEntry, NativeAutostart};
use floret_platform::hotkey::{HotkeyAction, HotkeyActionMap, HotkeyRegistry, poll_hotkey_events};
use floret_platform::single_instance::{InstanceMessage, NativeInstanceGuard};
use floret_platform::tray::{
    TrayCommand, TrayHandle, TrayMenuEntry, TraySpec, default_floret_icon, poll_menu_commands,
    poll_tray_clicks,
};
use gpui_kit::{App, BorrowAppContext as _, Global};

/// How often OS event channels are drained. Short enough that tray clicks
/// and shortcuts feel immediate, long enough to cost nothing while idle.
const PUMP_INTERVAL: Duration = Duration::from_millis(50);

/// The OS handles; a GPUI global so they live exactly as long as the app.
pub struct PlatformRuntime {
    tray: Option<TrayHandle>,
    hotkeys: Option<HotkeyRegistry>,
    hotkey_map: HotkeyActionMap,
    instance_messages: Option<Receiver<InstanceMessage>>,
    /// Holding the guard keeps this process the primary instance.
    _instance_guard: Option<NativeInstanceGuard>,
}

impl Global for PlatformRuntime {}

/// One OS event, decoupled from the channel it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlatformEvent {
    Tray(TrayCommand),
    TrayActivated,
    Hotkey(HotkeyAction),
    Instance(InstanceMessage),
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
    cx: &mut App,
) {
    let tray = build_tray(locale);
    let hotkeys = HotkeyRegistry::new()
        .inspect_err(|error| tracing::warn!(%error, "global shortcuts are unavailable"))
        .ok();
    let hotkey_map = hotkeys
        .as_ref()
        .map(HotkeyRegistry::action_map)
        .unwrap_or_default();
    cx.set_global(PlatformRuntime {
        tray,
        hotkeys,
        hotkey_map,
        instance_messages,
        _instance_guard: instance_guard,
    });
    for failure in apply_hotkeys(hotkey_config, cx) {
        tracing::warn!(
            accelerator = %failure.accelerator,
            error = %failure.error,
            "global shortcut not registered"
        );
    }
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
            runtime.tray = build_tray(locale);
        }
    });
}

/// Registers the configured global shortcuts, replacing earlier ones.
/// Returns the shortcuts that could not be registered.
pub fn apply_hotkeys(config: &HotkeyConfig, cx: &mut App) -> Vec<HotkeyFailure> {
    if !cx.has_global::<PlatformRuntime>() {
        return Vec::new();
    }
    cx.update_global::<PlatformRuntime, _>(|runtime, _| match runtime.hotkeys.as_mut() {
        Some(registry) => rebind_all(registry, config),
        None => Vec::new(),
    })
}

fn rebind_all(registry: &mut HotkeyRegistry, config: &HotkeyConfig) -> Vec<HotkeyFailure> {
    let wanted = [
        (HotkeyAction::NewNote, config.new_note.as_deref()),
        (HotkeyAction::ToggleNotes, config.toggle_notes.as_deref()),
    ];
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

/// Adds or removes the launch-at-login entry for the running executable.
pub fn sync_autostart(enabled: bool) -> anyhow::Result<()> {
    let entry = AutostartEntry {
        app_id: floret_core::APP_ID.to_owned(),
        display_name: floret_core::APP_NAME.to_owned(),
        executable: std::env::current_exe()?,
        args: Vec::new(),
    };
    NativeAutostart::new().set_enabled(&entry, enabled)?;
    Ok(())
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
                for event in events {
                    crate::commands::handle_platform_event(event, cx);
                }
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
    });
    events
}

/// The tray, or `None` (logged) where the desktop has no tray support.
fn build_tray(locale: Locale) -> Option<TrayHandle> {
    TrayHandle::build(&tray_spec(locale))
        .inspect_err(|error| tracing::warn!(%error, "tray icon unavailable"))
        .ok()
}

fn tray_spec(locale: Locale) -> TraySpec {
    let command = |command: TrayCommand, key: TextKey| TrayMenuEntry::Command {
        command,
        label: locale.tr(key).to_owned(),
    };
    TraySpec {
        tooltip: locale.tr(TextKey::TrayTooltip).to_owned(),
        icon: default_floret_icon(),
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
    fn tray_menu_is_localized_and_offers_every_command() {
        for locale in Locale::ALL {
            let spec = tray_spec(locale);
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
