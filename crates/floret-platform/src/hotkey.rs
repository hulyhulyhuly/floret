//! System-wide keyboard shortcuts.
//!
//! Platform notes for consumers:
//! - Linux: `global-hotkey` uses X11 key grabs. Under Wayland it only works
//!   for XWayland-focused apps; a portal (`GlobalShortcuts`) backend is future work.
//! - `GlobalHotKeyEvent::set_event_handler` can be installed only once per
//!   process (it is backed by a `OnceCell`); install it once at startup and
//!   route events through [`HotkeyActionMap`].

use std::collections::HashMap;
use std::sync::Arc;

use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use parking_lot::RwLock;

use crate::{PlatformError, Result};

/// Application commands reachable through global shortcuts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HotkeyAction {
    NewNote,
    ToggleNotes,
}

/// A resolved shortcut activation. Only key-down activations are reported;
/// key-up events carry no meaning for Floret's commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotkeyEvent {
    pub action: HotkeyAction,
}

/// Parses accelerators such as `CmdOrCtrl+Shift+N` or `Alt+Space`.
pub fn parse_accelerator(accelerator: &str) -> Result<HotKey> {
    accelerator
        .parse::<HotKey>()
        .map_err(|e| PlatformError::InvalidAccelerator {
            accelerator: accelerator.to_owned(),
            reason: e.to_string(),
        })
}

/// Thread-safe map from OS hotkey ids to actions.
///
/// Cheap to clone; hand a clone to the event handler thread so it can resolve
/// raw events without touching the (main-thread-only) manager.
#[derive(Debug, Clone, Default)]
pub struct HotkeyActionMap {
    inner: Arc<RwLock<HashMap<u32, HotkeyAction>>>,
}

impl HotkeyActionMap {
    pub fn resolve(&self, event: &GlobalHotKeyEvent) -> Option<HotkeyEvent> {
        if event.state != HotKeyState::Pressed {
            return None;
        }
        self.inner
            .read()
            .get(&event.id)
            .map(|&action| HotkeyEvent { action })
    }

    fn insert(&self, id: u32, action: HotkeyAction) {
        self.inner.write().insert(id, action);
    }

    fn remove(&self, id: u32) {
        self.inner.write().remove(&id);
    }
}

/// Owns the OS registrations. Create and use it on the main thread.
pub struct HotkeyRegistry {
    manager: GlobalHotKeyManager,
    registered: HashMap<HotkeyAction, HotKey>,
    actions: HotkeyActionMap,
}

impl HotkeyRegistry {
    pub fn new() -> Result<Self> {
        Ok(Self {
            manager: GlobalHotKeyManager::new()?,
            registered: HashMap::new(),
            actions: HotkeyActionMap::default(),
        })
    }

    /// Shared resolver for the event handler.
    pub fn action_map(&self) -> HotkeyActionMap {
        self.actions.clone()
    }

    /// Binds `action` to `accelerator`, replacing any previous binding of the
    /// same action. On failure the previous binding stays unregistered so the
    /// caller can report the conflict and fall back to "disabled".
    pub fn bind(&mut self, action: HotkeyAction, accelerator: &str) -> Result<()> {
        let hotkey = parse_accelerator(accelerator)?;
        self.unbind(action)?;
        self.manager.register(hotkey)?;
        self.actions.insert(hotkey.id(), action);
        self.registered.insert(action, hotkey);
        tracing::debug!(?action, accelerator, "registered global hotkey");
        Ok(())
    }

    pub fn unbind(&mut self, action: HotkeyAction) -> Result<()> {
        if let Some(hotkey) = self.registered.remove(&action) {
            self.actions.remove(hotkey.id());
            self.manager.unregister(hotkey)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cross_platform_accelerators() {
        let a = parse_accelerator("CmdOrCtrl+Alt+N").expect("valid");
        let b = parse_accelerator("cmdorctrl+alt+n").expect("case-insensitive");
        assert_eq!(a.id(), b.id());
    }

    #[test]
    fn rejects_invalid_accelerators() {
        let err = parse_accelerator("Ctrl+NotAKey").expect_err("invalid");
        assert!(matches!(err, PlatformError::InvalidAccelerator { .. }));
    }

    #[test]
    fn action_map_reports_presses_only() {
        let map = HotkeyActionMap::default();
        let hotkey = parse_accelerator("CmdOrCtrl+Alt+N").expect("valid");
        map.insert(hotkey.id(), HotkeyAction::NewNote);

        let pressed = GlobalHotKeyEvent {
            id: hotkey.id(),
            state: HotKeyState::Pressed,
        };
        let released = GlobalHotKeyEvent {
            state: HotKeyState::Released,
            ..pressed
        };
        assert_eq!(
            map.resolve(&pressed),
            Some(HotkeyEvent {
                action: HotkeyAction::NewNote
            })
        );
        assert_eq!(map.resolve(&released), None);

        map.remove(hotkey.id());
        assert_eq!(map.resolve(&pressed), None);
    }
}
